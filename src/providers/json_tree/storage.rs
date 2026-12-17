use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{IndexInfo, ProviderCapabilities, Storage};
use crate::providers::kv_common::validate_collection_name;
use crate::query::Filter;
use crate::utils::{compare_values, get_document_id_string};

use super::JsonTreeProvider;

pub(super) fn collection_path(base_dir: &Path, collection: &str) -> OrmResult<PathBuf> {
  validate_collection_name(collection)?;
  Ok(base_dir.join(collection))
}

fn doc_path(base_dir: &Path, collection: &str, id: &str) -> OrmResult<PathBuf> {
  validate_collection_name(collection)?;
  // id may contain '.' which maps to '/' on disk.
  let rel = id.replace('.', "/");
  if rel.contains("..") || rel.starts_with('/') || rel.starts_with('.') {
    return Err(OrmError::InvalidInput(format!(
      "invalid document id: {}",
      id
    )));
  }
  Ok(base_dir.join(collection).join(format!("{}.json", rel)))
}

fn id_of(doc: &Value) -> Option<String> {
  doc
    .get("id")
    .and_then(|v| v.as_str())
    .map(|s| s.to_string())
}

impl JsonTreeProvider {
  fn read_entries(
    &self,
    entries: std::fs::ReadDir,
    docs: &mut Vec<Value>,
    visited: &mut std::collections::HashSet<PathBuf>,
  ) -> OrmResult<()> {
    for entry in entries {
      let result: OrmResult<()> = (|| {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
          // A symlink can point back up the tree: read each real directory
          // once so a cycle terminates instead of overflowing the stack.
          let canonical = std::fs::canonicalize(&path)?;
          if !visited.insert(canonical) {
            return Ok(());
          }
          self.read_entries(std::fs::read_dir(path)?, docs, visited)?;
        } else if path.extension().is_some_and(|ext| ext == "json") {
          docs.push(serde_json::from_slice(&std::fs::read(path)?)?);
        }
        Ok(())
      })();
      if self.strict_reads {
        result?;
      }
    }
    Ok(())
  }

  // Count the documents under one collection directory, with the same
  // symlink-cycle protection as `read_entries` (no JSON parsing).
  pub(super) fn count_documents(
    &self,
    entries: std::fs::ReadDir,
    visited: &mut std::collections::HashSet<PathBuf>,
  ) -> OrmResult<u64> {
    let mut count = 0;
    for entry in entries {
      let entry = entry.map_err(OrmError::Io)?;
      let path = entry.path();
      let kind = entry.file_type().map_err(OrmError::Io)?;
      if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
        let canonical = std::fs::canonicalize(&path).map_err(OrmError::Io)?;
        if !visited.insert(canonical) {
          continue;
        }
        count += self.count_documents(std::fs::read_dir(path).map_err(OrmError::Io)?, visited)?;
      } else if path.extension().is_some_and(|ext| ext == "json") {
        count += 1;
      }
    }
    Ok(count)
  }

  pub(super) async fn ensure_loaded(&self, collection: &str) -> OrmResult<()> {
    validate_collection_name(collection)?;
    {
      let r = self.cache.read().await;
      if r.contains_key(collection) {
        return Ok(());
      }
    }
    let dir = collection_path(&self.base_dir, collection)?;
    let mut docs: Vec<Value> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    if let Ok(canonical) = std::fs::canonicalize(&dir) {
      visited.insert(canonical);
    }
    match std::fs::read_dir(&dir) {
      Ok(entries) => self.read_entries(entries, &mut docs, &mut visited)?,
      Err(error) if self.strict_reads && error.kind() != std::io::ErrorKind::NotFound => {
        return Err(error.into())
      }
      Err(_) => {}
    }
    let mut w = self.cache.write().await;
    w.entry(collection.to_string()).or_insert(docs);
    Ok(())
  }

  fn store_document(&self, collection: &str, doc: &Value, insert: bool) -> OrmResult<()> {
    let id = get_document_id_string(doc)?;
    let path = doc_path(&self.base_dir, collection, &id)?;
    let parent = path
      .parent()
      .ok_or_else(|| OrmError::InvalidInput(id.clone()))?;
    std::fs::create_dir_all(parent)?;
    let builder = tempfile::Builder::new();
    #[cfg(unix)]
    let builder = {
      use std::os::unix::fs::PermissionsExt;
      let mut builder = builder;
      builder.permissions(std::fs::Permissions::from_mode(0o666));
      builder
    };
    let tmp = builder.tempfile_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file(), doc)?;
    if insert {
      tmp.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
          OrmError::Duplicate(format!("id={id}"))
        } else {
          OrmError::Io(error.error)
        }
      })?;
    } else {
      tmp
        .persist(path)
        .map_err(|error| OrmError::Io(error.error))?;
    }
    Ok(())
  }
}

#[async_trait]
impl Storage for JsonTreeProvider {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    // Same id-minting rule as the flat JSON provider: a missing id is
    // generated, not rejected.
    if doc
      .get("id")
      .and_then(|v| v.as_str())
      .is_none_or(|s| s.is_empty())
    {
      doc["id"] = serde_json::json!(crate::utils::generate_id());
    }
    // reject duplicate
    {
      let r = self.cache.read().await;
      if let Some(recs) = r.get(collection) {
        let id = get_document_id_string(&doc)?;
        if recs
          .iter()
          .any(|r| id_of(r).as_deref() == Some(id.as_str()))
        {
          return Err(OrmError::Duplicate(format!("id={}", id)));
        }
      }
    }
    self.store_document(collection, &doc, true)?;
    let mut w = self.cache.write().await;
    let records = w.entry(collection.to_string()).or_default();
    records.push(doc.clone());
    Ok(doc)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let result = r
      .get(collection)
      .and_then(|recs| recs.iter().find(|d| id_of(d).as_deref() == Some(id)))
      .cloned();
    Ok(result)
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
    self.ensure_loaded(collection).await?;
    if let Value::Object(ref mut obj) = doc {
      obj.insert("id".to_string(), serde_json::json!(id));
    }
    // validate existence
    {
      let r = self.cache.read().await;
      let exists = r
        .get(collection)
        .map(|recs| recs.iter().any(|d| id_of(d).as_deref() == Some(id)))
        .unwrap_or(false);
      if !exists {
        return Err(OrmError::NotFound(format!("{}/{}", collection, id)));
      }
    }
    self.store_document(collection, &doc, false)?;
    let mut w = self.cache.write().await;
    let records = w
      .get_mut(collection)
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    let pos = records
      .iter()
      .position(|r| id_of(r).as_deref() == Some(id))
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    records[pos] = doc.clone();
    Ok(doc)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    // read existing
    let existing = self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    // One patch rule shared with the flat JSON provider (shallow merge + $inc).
    let merged = crate::utils::apply_patch(existing, patch);
    self.update(collection, id, merged).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self.ensure_loaded(collection).await?;
    let mut cache = self.cache.write().await;
    let Some(records) = cache.get_mut(collection) else {
      return Ok(false);
    };
    if !records
      .iter()
      .any(|record| id_of(record).as_deref() == Some(id))
    {
      return Ok(false);
    }
    match std::fs::remove_file(doc_path(&self.base_dir, collection, id)?) {
      Ok(()) => {}
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
      Err(error) => return Err(error.into()),
    }
    records.retain(|record| id_of(record).as_deref() != Some(id));
    Ok(true)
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
    self.ensure_loaded(collection).await?;
    // Collect ids to update
    let ids: Vec<String> = {
      let r = self.cache.read().await;
      r.get(collection)
        .map(|recs| {
          recs
            .iter()
            .filter(|d| filter.as_ref().is_none_or(|f| f.matches(d)))
            .filter_map(id_of)
            .collect()
        })
        .unwrap_or_default()
    };
    let mut count = 0;
    for id in ids {
      let existing = self
        .find_by_id(collection, &id)
        .await?
        .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
      let mut merged = existing;
      if let (Value::Object(base), Value::Object(patch)) = (&mut merged, &updates) {
        for (k, v) in patch {
          if k != "$inc" {
            base.insert(k.clone(), v.clone());
          }
        }
      }
      self.update(collection, &id, merged).await?;
      count += 1;
    }
    Ok(count)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    self.ensure_loaded(collection).await?;
    let ids: Vec<String> = {
      let r = self.cache.read().await;
      r.get(collection)
        .map(|recs| {
          recs
            .iter()
            // None means match-all, the same contract as every backend.
            .filter(|d| filter.as_ref().is_none_or(|f| f.matches(d)))
            .filter_map(id_of)
            .collect()
        })
        .unwrap_or_default()
    };
    let mut deleted = 0;
    for id in ids {
      if self.delete(collection, &id).await? {
        deleted += 1;
      }
    }
    Ok(deleted)
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Ok(())
  }
  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Ok(())
  }
  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Ok(Vec::new())
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
  }

  async fn health_check(&self) -> OrmResult<bool> {
    Ok(true)
  }

  async fn find_all(&self, collection: &str) -> OrmResult<Vec<Value>> {
    self
      .find_many(collection, None, None, None, None, true)
      .await
  }

  async fn exists(&self, collection: &str, id: &str) -> OrmResult<bool> {
    Ok(self.find_by_id(collection, id).await?.is_some())
  }
}
