use super::line_protocol::{quote_literal, quote_measurement};
use super::provider::InfluxDbProvider;
use super::response::{docs_from_last_series, parse_response};
use crate::providers::kv_common;
// InfluxDB provider — a native time-series backend (feature `influxdb`).
//
// InfluxDB is a time-series store, not a document store, so the mapping is:
//
//   * collection  -> measurement
//   * document id -> tag `id` (tags are indexed, so `WHERE id='..'` is cheap)
//   * document    -> field `doc`, the whole document as one JSON string
//
// Keeping the document in a single string field avoids InfluxDB's field-type
// conflicts (a field is typed once per measurement) and lets a document carry
// arbitrary nested JSON. Filtering, sorting and pagination therefore happen
// in memory after the read, exactly as `RedisProvider` and `EtcdProvider`
// do it.
//
// The one real mismatch with a document store: InfluxDB has no unique key, so
// writing the same id twice APPENDS a second point instead of replacing it.
// Every read therefore goes through `LAST(doc) ... GROUP BY id`, which keeps
// the newest point per id and makes a document store's "one row per id" hold
// again. `count` uses the same dedup so it agrees with `find_many`.
//
// Because there is no unique constraint, `insert` and `update` check
// existence first. That check-then-write is not atomic — etcd's `Txn`
// compare was — so a concurrent writer can still slip a duplicate in. It is
// documented rather than papered over.

use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities, Storage};
use crate::query::Filter;
// (compare_values, generate_id now in kv_common)
use async_trait::async_trait;
use influxdb::ReadQuery;
use serde_json::Value;

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

#[async_trait]
impl Storage for InfluxDbProvider {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    crate::utils::validate_collection_simple(collection)?;

    let id = kv_common::document_id_or_new(&doc);
    let mut doc_with_id = doc;
    if let Some(obj) = doc_with_id.as_object_mut() {
      obj.insert("id".to_string(), Value::String(id.clone()));
    }

    // No unique constraint exists, so existence is checked first. See the
    // module comment: this is a check-then-write, not an atomic compare.
    if self.exists_id(collection, &id).await? {
      return Err(OrmError::Duplicate(format!(
        "{}/{} already exists",
        collection, id
      )));
    }

    self.write_doc(collection, &id, &doc_with_id).await?;
    Ok(doc_with_id)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    crate::utils::validate_collection_simple(collection)?;
    let sql = format!(
      "SELECT LAST(doc) FROM {} WHERE id={} GROUP BY id",
      quote_measurement(collection),
      quote_literal(id)
    );
    let body = self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB query failed: {}", e)))?;
    let docs = docs_from_last_series(parse_response(&body)?)?;
    Ok(docs.into_iter().next())
  }

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    let documents = self.read_all(collection).await?;
    Ok(kv_common::select_documents(
      documents, filter, skip, limit, sort_by, sort_asc,
    ))
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    crate::utils::validate_collection_simple(collection)?;

    if !self.exists_id(collection, id).await? {
      return Err(OrmError::NotFound(format!("{}/{}", collection, id)));
    }

    let mut doc_with_id = doc;
    if let Some(obj) = doc_with_id.as_object_mut() {
      obj.insert("id".to_string(), Value::String(id.to_string()));
    }

    self.write_doc(collection, id, &doc_with_id).await?;
    Ok(doc_with_id)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    let mut doc = self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;

    if let (Some(patch_obj), Some(doc_obj)) = (patch.as_object(), doc.as_object_mut()) {
      for (key, value) in patch_obj {
        doc_obj.insert(key.clone(), value.clone());
      }
    }

    if let Some(obj) = doc.as_object_mut() {
      self
        .update(collection, id, Value::Object(obj.clone()))
        .await
    } else {
      Err(OrmError::InvalidQuery(
        "Document is not an object".to_string(),
      ))
    }
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    crate::utils::validate_collection_simple(collection)?;

    // `DELETE` reports nothing about how many points it removed, so the
    // existence check comes first to answer `true`/`false` honestly.
    let existed = self.exists_id(collection, id).await?;
    if !existed {
      return Ok(false);
    }

    let sql = format!(
      "DELETE FROM {} WHERE id={}",
      quote_measurement(collection),
      quote_literal(id)
    );
    // The client routes anything without SELECT/SHOW as a POST, which is
    // what InfluxDB requires for DELETE.
    self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB delete failed: {}", e)))?;
    Ok(true)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    let documents = self.read_all(collection).await?;

    let mut deleted = 0usize;
    for doc in &documents {
      if !filter.as_ref().is_none_or(|f| f.matches(doc)) {
        continue;
      }
      let Some(id) = kv_common::document_id(doc) else {
        continue;
      };
      if self.delete(collection, &id).await? {
        deleted += 1;
      }
    }
    Ok(deleted)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    let documents = self.read_all(collection).await?;

    let mut updated = 0usize;
    for mut doc in documents {
      if !filter.as_ref().is_none_or(|f| f.matches(&doc)) {
        continue;
      }
      let Some(id) = kv_common::document_id(&doc) else {
        continue;
      };

      if let (Some(updates_obj), Some(doc_obj)) = (updates.as_object(), doc.as_object_mut()) {
        for (key, value) in updates_obj {
          doc_obj.insert(key.clone(), value.clone());
        }
      }

      self.write_doc(collection, &id, &doc).await?;
      updated += 1;
    }
    Ok(updated)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    crate::utils::validate_collection_simple(collection)?;

    // Unfiltered: count distinct ids server-side. The subquery applies the
    // same LAST-per-id dedup the reads use, so the two always agree.
    if filter.is_none() {
      let sql = format!(
        "SELECT COUNT(*) FROM (SELECT LAST(doc) FROM {} GROUP BY id)",
        quote_measurement(collection)
      );
      let body = self
        .client
        .query(ReadQuery::new(sql))
        .await
        .map_err(|e| OrmError::Query(format!("InfluxDB count failed: {}", e)))?;
      let series = parse_response(&body)?;

      for s in &series {
        let Some(idx) = s.columns.iter().position(|c| c.starts_with("count")) else {
          continue;
        };
        for row in &s.values {
          if let Some(Value::Number(n)) = row.get(idx) {
            return Ok(n.as_u64().unwrap_or(0));
          }
        }
      }
      return Ok(0);
    }

    // Filtered: InfluxQL cannot express the generic filter model, so the
    // documents are read and counted in memory, as the other KV providers do.
    let documents = self.read_all(collection).await?;
    Ok(
      documents
        .iter()
        .filter(|doc| filter.is_some_and(|f| f.matches(doc)))
        .count() as u64,
    )
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "InfluxDB indexes its own series; measurements take no user indexes".to_string(),
    ))
  }

  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "InfluxDB indexes its own series; measurements take no user indexes".to_string(),
    ))
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(OrmError::NotSupported(
      "InfluxDB indexes its own series; measurements take no user indexes".to_string(),
    ))
  }

  fn capabilities(&self) -> ProviderCapabilities {
    // RawQueries is advertised because `execute_raw` really does run
    // InfluxQL. Aggregation stays off: `aggregate` takes a Mongo-style
    // pipeline, which InfluxQL cannot execute.
    ProviderCapabilities::none().with(Capability::RawQueries)
  }

  async fn health_check(&self) -> OrmResult<bool> {
    Ok(self.client.ping().await.is_ok())
  }
}
