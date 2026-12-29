use super::config::validate_collection_name;
use super::provider::JsonProvider;
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities, Storage};
use crate::query::Filter;
use crate::utils::{compare_values, generate_id, get_document_id_string};

#[async_trait]
impl Storage for JsonProvider {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;

    if doc
      .get("id")
      .and_then(|v| v.as_str())
      .is_none_or(|s| s.is_empty())
    {
      doc["id"] = json!(generate_id());
    }

    // Manifest-aware validation runs before the write; collections without a
    // manifest entry take the exact same path as before.
    self.validate_manifest_write(collection, &doc, None).await?;

    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Err(OrmError::NotFound(collection.into()));
        };
        let id = get_document_id_string(&doc)?;
        if records.iter().any(|r| Self::id_of(r) == Some(&id)) {
          return Err(OrmError::Duplicate(format!("id={}", id)));
        }
        records.push(doc.clone());
        Ok((doc, true))
      })
      .await
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    Ok(
      r.get(collection)
        .and_then(|recs| recs.iter().find(|d| Self::id_of(d) == Some(id)))
        .cloned(),
    )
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
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let records = match r.get(collection) {
      Some(v) => v,
      None => return Ok(vec![]),
    };

    let mut results: Vec<Value> = records
      .iter()
      .filter(|d| filter.is_none_or(|f| f.matches(d)))
      .cloned()
      .collect();

    if let Some(field) = sort_by {
      results.sort_by(|a, b| {
        let av = a.get(field);
        let bv = b.get(field);
        let ord = compare_values(av, bv);
        if sort_asc {
          ord
        } else {
          ord.reverse()
        }
      });
    }

    let skip = skip.unwrap_or(0) as usize;
    let results: Vec<Value> = results.into_iter().skip(skip).collect();
    let results = match limit {
      Some(n) => results.into_iter().take(n as usize).collect(),
      None => results,
    };

    Ok(results)
  }

  async fn update(&self, collection: &str, id: &str, mut doc: Value) -> OrmResult<Value> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;

    let inc_result: Option<Value> = {
      let r = self.cache.read().await;
      if let Some(records) = r.get(collection) {
        if let Some(existing) = records.iter().find(|rec| Self::id_of(rec) == Some(id)) {
          if let (Value::Object(doc_obj), Value::Object(existing_obj)) = (&doc, existing) {
            if let Some(inc_ops) = doc_obj.get("$inc").and_then(|v| v.as_object()) {
              let mut new_doc = doc_obj.clone();
              for (field, delta) in inc_ops {
                if let (Some(current), Some(delta_num)) = (existing_obj.get(field), delta.as_i64())
                {
                  let new_val = if let Some(c) = current.as_i64() {
                    serde_json::json!(c + delta_num)
                  } else if let Some(c) = current.as_f64() {
                    serde_json::json!(c + delta_num as f64)
                  } else {
                    continue;
                  };
                  new_doc.insert(field.clone(), new_val);
                }
              }
              Some(Value::Object(new_doc))
            } else {
              None
            }
          } else {
            None
          }
        } else {
          None
        }
      } else {
        None
      }
    };

    if let Value::Object(ref mut obj) = doc {
      obj.remove("$inc");
    }

    if let Some(new_doc) = inc_result {
      doc = new_doc;
    }

    // Validate the prospective replacement with its id present.
    let mut candidate = doc.clone();
    if let Value::Object(ref mut obj) = candidate {
      obj.insert("id".to_string(), json!(id));
    }
    self
      .validate_manifest_write(collection, &candidate, Some(id))
      .await?;

    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Err(OrmError::NotFound(collection.into()));
        };
        let pos = records
          .iter()
          .position(|r| Self::id_of(r) == Some(id))
          .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;

        if let Value::Object(ref mut obj) = doc {
          obj.insert("id".to_string(), json!(id));
        }
        records[pos] = doc.clone();
        Ok((doc, true))
      })
      .await
  }

  async fn update_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
    mut doc: Value,
  ) -> OrmResult<Value> {
    // Separate lock-free opens can have independent caches. A comparison
    // against one of them cannot guarantee a conditional write.
    if self.root_lock.is_none() {
      return Err(OrmError::NotSupported(
        "Conditional updates require an exclusively locked JSON store".into(),
      ));
    }
    if id.is_empty() || Self::id_of(expected) != Some(id) {
      return Err(OrmError::InvalidInput(
        "Expected row identity mismatch".into(),
      ));
    }
    let fields = doc.as_object_mut().ok_or_else(|| {
      OrmError::InvalidInput("A conditional update requires a replacement object".into())
    })?;
    if fields.get("id").is_some_and(|v| v != &expected["id"]) || fields.contains_key("$inc") {
      return Err(OrmError::InvalidInput(
        "Replace the row without changing its identity or using increments".into(),
      ));
    }
    fields.insert("id".into(), expected["id"].clone());

    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;
    self
      .validate_manifest_write(collection, &doc, Some(id))
      .await?;
    // Compare inside the same staged edit that owns the flush and cache
    // publication. A stale snapshot must fail even on a no-op replacement.
    self
      .commit_records(collection, guard, |records| {
        let mut matching = records
          .into_iter()
          .flatten()
          .filter(|row| Self::id_of(row) == Some(id));
        let row = matching
          .next()
          .ok_or_else(|| OrmError::NotFound(collection.into()))?;
        if matching.next().is_some() || &*row != expected {
          return Err(OrmError::Transaction(
            "The record changed. Reload before saving.".into(),
          ));
        }
        let changed = *row != doc;
        if changed {
          *row = doc.clone();
        }
        Ok((doc, changed))
      })
      .await
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;

    // Build the prospective document under a short read lock, then validate it
    // before committing — validation needs locks of its own.
    let mut updated = {
      let r = self.cache.read().await;
      let records = r
        .get(collection)
        .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
      let base = records
        .iter()
        .find(|rec| Self::id_of(rec) == Some(id))
        .cloned()
        .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
      crate::utils::apply_patch(base, patch)
    };
    if let Value::Object(ref mut obj) = updated {
      obj.insert("id".to_string(), json!(id));
    }
    self
      .validate_manifest_write(collection, &updated, Some(id))
      .await?;

    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Err(OrmError::NotFound(collection.into()));
        };
        let pos = records
          .iter()
          .position(|r| Self::id_of(r) == Some(id))
          .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
        records[pos] = updated.clone();
        Ok((updated, true))
      })
      .await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;
    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Ok((false, false));
        };
        let before = records.len();
        records.retain(|r| Self::id_of(r) != Some(id));
        let removed = records.len() < before;
        Ok((removed, removed))
      })
      .await
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let count = r
      .get(collection)
      .map(|recs| {
        recs
          .iter()
          .filter(|d| filter.is_none_or(|f| f.matches(d)))
          .count()
      })
      .unwrap_or(0);
    Ok(count as u64)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;
    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Ok((0, false));
        };
        let mut count = 0;
        for record in records.iter_mut() {
          if filter.as_ref().is_none_or(|f| f.matches(record)) {
            if let (Value::Object(base), Value::Object(patch)) = (record, &updates) {
              for (k, v) in patch {
                base.insert(k.clone(), v.clone());
              }
            }
            count += 1;
          }
        }
        Ok((count, count > 0))
      })
      .await
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    let guard = self.write_lock(collection).await?;
    self.ensure_loaded(collection).await?;
    self
      .commit_records(collection, guard, |records| {
        let Some(records) = records else {
          return Ok((0, false));
        };
        let before = records.len();
        records.retain(|r| filter.as_ref().is_some_and(|f| !f.matches(r)));
        let deleted = before - records.len();
        Ok((deleted, deleted > 0))
      })
      .await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    let _permit = self.write_permit().await?;
    validate_collection_name(collection)?;
    let name = index.resolved_name(collection);
    let info = IndexInfo {
      name: name.clone(),
      collection: collection.to_string(),
      fields: index.get_fields().iter().map(|(f, _)| f.clone()).collect(),
      index_type: format!("{:?}", index.get_index_type()),
      unique: index.is_unique(),
      sparse: index.is_sparse(),
    };
    {
      let mut indexes = self.indexes.write().await;
      let list = indexes.entry(collection.to_string()).or_default();
      list.retain(|existing| existing.name != name);
      list.push(info);
    }
    self.persist_indexes().await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    let _permit = self.write_permit().await?;
    validate_collection_name(collection)?;
    {
      let mut indexes = self.indexes.write().await;
      if let Some(list) = indexes.get_mut(collection) {
        list.retain(|existing| existing.name != index_name);
      }
    }
    self.persist_indexes().await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    validate_collection_name(collection)?;
    Ok(
      self
        .indexes
        .read()
        .await
        .get(collection)
        .cloned()
        .unwrap_or_default(),
    )
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
      .with(Capability::Aggregation)
      .with(Capability::Transactions)
  }

  async fn health_check(&self) -> OrmResult<bool> {
    Ok(true)
  }

  async fn insert_many(&self, collection: &str, docs: Vec<Value>) -> OrmResult<usize> {
    let mut count = 0;
    for doc in docs {
      self.insert(collection, doc).await?;
      count += 1;
    }
    Ok(count)
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    use crate::aggregation::AggregationPipeline;
    let all_docs = self.find_all(collection).await?;
    let pipeline = AggregationPipeline::try_from(pipeline)?;
    pipeline.execute_docs(all_docs).await
  }
}
