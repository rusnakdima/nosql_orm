use super::response::{parse_response};
use super::provider::InfluxDbProvider;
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
use crate::provider::{
  AdminCommands, Capability, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth,
  FieldInfo, IndexInfo, ProviderCapabilities, RawResult, SchemaIntrospection, Storage,
  TransactionControl, TransactionId,
};
use crate::query::Filter;
// (compare_values, generate_id now in kv_common)
use async_trait::async_trait;
use influxdb::{Client, ReadQuery};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

#[async_trait]
impl SchemaIntrospection for InfluxDbProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let body = self
      .client
      .query(ReadQuery::new("SHOW MEASUREMENTS"))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB SHOW failed: {}", e)))?;
    let series = parse_response(&body)?;

    let mut names = Vec::new();
    for s in &series {
      let name_idx = s.columns.iter().position(|c| c == "name").unwrap_or(0);
      for row in &s.values {
        if let Some(Value::String(name)) = row.get(name_idx) {
          names.push(name.clone());
        }
      }
    }
    names.sort();

    let mut result = Vec::with_capacity(names.len());
    for name in names {
      let document_count = self.count(&name, None).await.unwrap_or(0);
      result.push(CollectionMeta {
        name,
        document_count,
        size_bytes: 0,
        created_at: None,
        updated_at: None,
      });
    }
    Ok(result)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let documents = self.read_all(collection).await?;
    let mut fields: HashMap<String, FieldInfo> = HashMap::new();

    for doc in &documents {
      let Some(obj) = doc.as_object() else {
        continue;
      };
      for (name, value) in obj {
        let kind = crate::utils::value_kind(value);
        match fields.get_mut(name) {
          Some(info) if info.field_type != kind && info.field_type != "mixed" => {
            info.field_type = "mixed".to_string();
          }
          Some(_) => {}
          None => {
            fields.insert(
              name.clone(),
              FieldInfo {
                name: name.clone(),
                field_type: kind.to_string(),
                nullable: true,
                default_value: None,
              },
            );
          }
        }
      }
    }

    let mut fields: Vec<_> = fields.into_iter().collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields: fields.into_iter().collect(),
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    crate::utils::validate_collection_simple(collection)?;
    let document_count = self.count(collection, None).await?;
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count,
      size_bytes: 0,
      storage_size_bytes: 0,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: 0,
    })
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(OrmError::NotSupported(
      "InfluxDB indexes its own series; measurements take no user indexes".to_string(),
    ))
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    // `Client` keeps the database it was built with and exposes it.
    Ok(self.client.database_name().to_string())
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    let body = self
      .client
      .query(ReadQuery::new("SHOW DATABASES"))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB SHOW failed: {}", e)))?;
    let series = parse_response(&body)?;

    let mut names = Vec::new();
    for s in &series {
      let name_idx = s.columns.iter().position(|c| c == "name").unwrap_or(0);
      for row in &s.values {
        if let Some(Value::String(name)) = row.get(name_idx) {
          names.push(name.clone());
        }
      }
    }
    Ok(names)
  }
}

