use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{
  AdminCommands, Capability, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth,
  FieldInfo, IndexInfo, ProviderCapabilities, RawResult, SchemaIntrospection, Storage,
  TransactionControl, TransactionId,
};
use crate::query::Filter;
use crate::structure::{
  blocking_violations, validate_records, StructureManifest, StructureViolationCode,
};
use crate::utils::{compare_values, generate_id, get_document_id_string};

type Store = Arc<RwLock<HashMap<String, Vec<Value>>>>;

// The JSON provider's own document cache. Named for the provider so it does
// not collide with the query cache's QueryCacheConfig.
#[derive(Clone)]
pub struct JsonCacheConfig {
  pub max_entries_per_collection: usize,
  pub ttl_seconds: Option<u64>,
}

impl Default for JsonCacheConfig {
  fn default() -> Self {
    Self {
      max_entries_per_collection: 10000,
      ttl_seconds: Some(3600),
    }
  }
}

#[derive(Clone)]
pub struct JsonProviderConfig {
  pub base_dir: PathBuf,
  pub cache_config: JsonCacheConfig,
  // Optional 3NF structure contract. Collections absent from it keep the
  // provider's historic behavior byte-for-byte.
  pub structure_manifest: Option<StructureManifest>,
}

impl JsonProviderConfig {
  pub fn new(base_dir: impl AsRef<Path>) -> Self {
    let base_dir = base_dir.as_ref();
    // Check for NOSQL_ORM_DATA_DIR environment variable
    // If set, prepend it to the base_dir to allow centralized path configuration
    let final_path = if let Ok(data_dir) = std::env::var("NOSQL_ORM_DATA_DIR") {
      PathBuf::from(data_dir).join(base_dir)
    } else {
      base_dir.to_path_buf()
    };
    Self {
      base_dir: final_path,
      cache_config: JsonCacheConfig::default(),
      structure_manifest: None,
    }
  }

  pub fn with_cache_config(mut self, config: JsonCacheConfig) -> Self {
    self.cache_config = config;
    self
  }

  pub fn with_structure_manifest(mut self, manifest: StructureManifest) -> Self {
    self.structure_manifest = Some(manifest);
    self
  }
}

fn validate_collection_name(name: &str) -> OrmResult<()> {
  if name.is_empty() {
    return Err(OrmError::InvalidInput(
      "Collection name cannot be empty".to_string(),
    ));
  }
  if name.len() > 255 {
    return Err(OrmError::InvalidInput(
      "Collection name exceeds maximum length of 255".to_string(),
    ));
  }
  if name.contains("..") || name.contains('/') || name.contains('\\') {
    return Err(OrmError::InvalidInput(
      "Collection name contains invalid characters (path traversal)".to_string(),
    ));
  }
  if name.starts_with('.') {
    return Err(OrmError::InvalidInput(
      "Collection name cannot start with a dot".to_string(),
    ));
  }
  Ok(())
}

#[derive(Clone)]
pub struct JsonProvider {
  base_dir: PathBuf,
  cache: Store,
  cache_config: JsonCacheConfig,
  access_order: Arc<RwLock<HashMap<String, VecDeque<String>>>>,
  // Declared indexes, persisted to `_indexes.json` beside the collections.
  // The JSON provider scans collection arrays rather than maintaining index
  // structures, so an index is bookkeeping: it must survive create/drop and
  // be reportable, never silently discarded.
  indexes: Arc<RwLock<HashMap<String, Vec<IndexInfo>>>>,
  // Transaction state: (transaction_id, backup_dir). None when no transaction active.
  transaction_state: Arc<Mutex<Option<(TransactionId, PathBuf)>>>,
  // Optional 3NF contract. Never set by default; see config builder.
  structure_manifest: Arc<RwLock<Option<StructureManifest>>>,
}

impl JsonProvider {
  pub async fn new(base_dir: impl AsRef<Path>) -> OrmResult<Self> {
    Self::with_config(JsonProviderConfig::new(base_dir)).await
  }

  pub async fn with_config(config: JsonProviderConfig) -> OrmResult<Self> {
    tokio::fs::create_dir_all(&config.base_dir).await?;

    let indexes_path = config.base_dir.join("_indexes.json");
    let indexes = if indexes_path.exists() {
      let content = tokio::fs::read_to_string(&indexes_path).await?;
      serde_json::from_str::<HashMap<String, Vec<IndexInfo>>>(&content).unwrap_or_default()
    } else {
      HashMap::new()
    };

    Ok(Self {
      base_dir: config.base_dir,
      cache: Arc::new(RwLock::new(HashMap::new())),
      cache_config: config.cache_config,
      access_order: Arc::new(RwLock::new(HashMap::new())),
      indexes: Arc::new(RwLock::new(indexes)),
      transaction_state: Arc::new(Mutex::new(None)),
      structure_manifest: Arc::new(RwLock::new(config.structure_manifest)),
    })
  }

  fn indexes_path(&self) -> PathBuf {
    self.base_dir.join("_indexes.json")
  }

  async fn persist_indexes(&self) -> OrmResult<()> {
    let indexes = self.indexes.read().await;
    let content = serde_json::to_string_pretty(&*indexes)?;
    tokio::fs::write(self.indexes_path(), content).await?;
    Ok(())
  }

  async fn evict_if_needed(&self, collection: &str) {
    let mut cache = self.cache.write().await;
    let mut access = self.access_order.write().await;

    if let Some(records) = cache.get(collection) {
      if records.len() >= self.cache_config.max_entries_per_collection {
        if let Some(ids) = access.get_mut(collection) {
          if let Some(oldest_id) = ids.pop_front() {
            if let Some(r) = cache.get_mut(collection) {
              r.retain(|doc| Self::id_of(doc) != Some(&oldest_id))
            }
          }
        }
      }
    }
  }

  fn collections_dir(&self) -> PathBuf {
    let data_dir = self.base_dir.join("data");
    if data_dir.is_dir() {
      return data_dir;
    }
    self.base_dir.clone()
  }

  pub(crate) fn collection_path(&self, collection: &str) -> PathBuf {
    self.collections_dir().join(format!("{}.json", collection))
  }

  async fn validated_collection_path(&self, collection: &str) -> OrmResult<PathBuf> {
    validate_collection_name(collection)?;
    Ok(self.collection_path(collection))
  }

  pub(crate) async fn ensure_loaded(&self, collection: &str) -> OrmResult<()> {
    {
      let r = self.cache.read().await;
      if r.contains_key(collection) {
        return Ok(());
      }
    }

    let path = self.validated_collection_path(collection).await?;
    let records: Vec<Value> = if path.exists() {
      let raw = tokio::fs::read_to_string(&path).await?;
      serde_json::from_str(&raw)?
    } else {
      vec![]
    };

    let mut w = self.cache.write().await;
    let mut access = self.access_order.write().await;
    w.entry(collection.to_string()).or_insert(records);
    access
      .entry(collection.to_string())
      .or_insert(VecDeque::new());
    Ok(())
  }

  async fn track_access(&self, collection: &str, id: &str) {
    let mut access = self.access_order.write().await;
    if let Some(ids) = access.get_mut(collection) {
      if let Some(pos) = ids.iter().position(|i| i == id) {
        ids.remove(pos);
      }
      ids.push_back(id.to_string());
    }
  }

  pub(crate) async fn flush(&self, collection: &str) -> OrmResult<()> {
    let r = self.cache.read().await;
    if let Some(records) = r.get(collection) {
      let path = self.validated_collection_path(collection).await?;
      let json_str = serde_json::to_string_pretty(records)?;
      tokio::fs::write(&path, json_str).await?;
    }
    Ok(())
  }

  fn id_of(doc: &Value) -> Option<&str> {
    crate::utils::get_document_id(doc)
  }

  // Pure patch application, shared by the read-then-validate patch path.
  fn apply_patch(mut base: Value, patch: Value) -> Value {
    if let (Value::Object(ref mut target), Value::Object(updates)) = (&mut base, patch) {
      if let Some(inc_ops) = updates.get("$inc").and_then(|v| v.as_object()) {
        for (field, delta) in inc_ops {
          if let (Some(current), Some(delta_num)) = (target.get(field), delta.as_i64()) {
            if let Some(new_val) = current.as_i64().map(|c| c + delta_num) {
              target.insert(field.clone(), serde_json::json!(new_val));
            } else if let Some(new_val) = current.as_f64().map(|c| c + delta_num as f64) {
              target.insert(field.clone(), serde_json::json!(new_val));
            }
          }
        }
      }
      for (key, value) in updates {
        if key != "$inc" {
          target.insert(key, value);
        }
      }
    }
    base
  }

  pub async fn clear_cache(&self) -> OrmResult<()> {
    let mut cache = self.cache.write().await;
    let mut access = self.access_order.write().await;
    cache.clear();
    access.clear();
    Ok(())
  }

  // ─────────────────────────────────────────────────────────────────────
  // Structure-manifest enforcement (opt-in, backward compatible)
  // ─────────────────────────────────────────────────────────────────────

  // Attach (or replace) the 3NF structure contract at runtime.
  pub async fn set_structure_manifest(&self, manifest: StructureManifest) {
    *self.structure_manifest.write().await = Some(manifest);
  }

  pub async fn structure_manifest(&self) -> Option<StructureManifest> {
    self.structure_manifest.read().await.clone()
  }

  // Declare every index the manifest asks for. The JSON provider treats an
  // index as bookkeeping (it scans collection arrays), but the unique bit is
  // persisted in `_indexes.json` and reported like any other index.
  pub async fn apply_structure_indexes(&self) -> OrmResult<usize> {
    let Some(manifest) = self.structure_manifest().await else {
      return Ok(0);
    };
    let mut created = 0;
    for (collection, index) in manifest.index_declarations() {
      self.create_index(&collection, &index).await?;
      created += 1;
    }
    Ok(created)
  }

  // Validate one prospective write against the SAME core the engine uses.
  // `replace_id` is Some when an existing document is being overwritten.
  async fn validate_manifest_write(
    &self,
    collection: &str,
    doc: &Value,
    replace_id: Option<&str>,
  ) -> OrmResult<()> {
    let Some(manifest) = self.structure_manifest().await else {
      return Ok(());
    };
    if manifest.collection(collection).is_none() {
      return Ok(()); // no contract for this collection — historic behavior
    }

    // Load the whole declared snapshot before taking any long-held lock: FK
    // checks need sibling collections, and ensure_loaded takes the cache lock.
    for name in manifest.collections.keys() {
      self.ensure_loaded(name).await?;
    }
    let (mut all, existing) = {
      let cache = self.cache.read().await;
      let mut all = BTreeMap::new();
      for name in manifest.collections.keys() {
        all.insert(name.clone(), cache.get(name).cloned().unwrap_or_default());
      }
      let existing = all.get(collection).cloned().unwrap_or_default();
      (all, existing)
    };

    let mut records = existing;
    match replace_id {
      Some(id) => {
        if let Some(pos) = records.iter().position(|r| Self::id_of(r) == Some(id)) {
          records[pos] = doc.clone();
        } else {
          records.push(doc.clone());
        }
      }
      None => records.push(doc.clone()),
    }
    let id = doc
      .get("id")
      .and_then(Value::as_str)
      .unwrap_or("<new>")
      .to_string();
    all.insert(collection.to_string(), records);

    Self::manifest_write_check(&manifest, collection, &all, &id)
  }

  fn manifest_write_check(
    manifest: &StructureManifest,
    collection: &str,
    all: &BTreeMap<String, Vec<Value>>,
    id: &str,
  ) -> OrmResult<()> {
    let findings = validate_records(manifest, all);
    // Pre-existing violations in sibling records must not block this write.
    let mine: Vec<_> = blocking_violations(&findings)
      .into_iter()
      .filter(|v| v.collection == collection && v.record == id)
      .collect();
    if mine.is_empty() {
      return Ok(());
    }
    let duplicate = mine.iter().any(|v| {
      matches!(
        v.code,
        StructureViolationCode::DuplicatePrimaryKey | StructureViolationCode::UniqueViolation
      )
    });
    let message = format!("{}: {}", collection, mine[0].message);
    if duplicate {
      Err(OrmError::Duplicate(message))
    } else {
      Err(OrmError::Validation(message))
    }
  }
}

#[async_trait]
impl Storage for JsonProvider {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    self.evict_if_needed(collection).await;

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

    let mut w = self.cache.write().await;
    let records = w.entry(collection.to_string()).or_default();

    let id = get_document_id_string(&doc)?;
    if records.iter().any(|r| Self::id_of(r) == Some(&id)) {
      return Err(OrmError::Duplicate(format!("id={}", id)));
    }
    records.push(doc.clone());
    drop(w);

    self.track_access(collection, &id).await;
    self.flush(collection).await?;
    Ok(doc)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let result = r
      .get(collection)
      .and_then(|recs| recs.iter().find(|d| Self::id_of(d) == Some(id)))
      .cloned();
    drop(r);
    if result.is_some() {
      self.track_access(collection, id).await;
    }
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

    let mut w = self.cache.write().await;
    let records = w
      .get_mut(collection)
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;

    let pos = records
      .iter()
      .position(|r| Self::id_of(r) == Some(id))
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;

    if let Value::Object(ref mut obj) = doc {
      obj.insert("id".to_string(), json!(id));
    }
    records[pos] = doc.clone();
    drop(w);
    self.flush(collection).await?;
    Ok(doc)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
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
      Self::apply_patch(base, patch)
    };
    if let Value::Object(ref mut obj) = updated {
      obj.insert("id".to_string(), json!(id));
    }
    self
      .validate_manifest_write(collection, &updated, Some(id))
      .await?;

    let mut w = self.cache.write().await;
    let records = w
      .get_mut(collection)
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    let pos = records
      .iter()
      .position(|r| Self::id_of(r) == Some(id))
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    records[pos] = updated.clone();
    drop(w);
    self.flush(collection).await?;
    Ok(updated)
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self.ensure_loaded(collection).await?;
    let mut w = self.cache.write().await;
    let records = match w.get_mut(collection) {
      Some(r) => r,
      None => return Ok(false),
    };

    let before = records.len();
    records.retain(|r| Self::id_of(r) != Some(id));
    let removed = records.len() < before;
    drop(w);

    if removed {
      self.flush(collection).await?;
    }
    Ok(removed)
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
    let mut w = self.cache.write().await;
    let records = w
      .get_mut(collection)
      .ok_or_else(|| OrmError::NotFound(format!("collection={}", collection)))?;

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
    drop(w);

    if count > 0 {
      self.flush(collection).await?;
    }
    Ok(count)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    self.ensure_loaded(collection).await?;
    let mut w = self.cache.write().await;
    let records = match w.get_mut(collection) {
      Some(r) => r,
      None => return Ok(0),
    };

    let before = records.len();
    records.retain(|r| filter.as_ref().is_some_and(|f| !f.matches(r)));
    let deleted = before - records.len();
    drop(w);

    if deleted > 0 {
      self.flush(collection).await?;
    }
    Ok(deleted)
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    validate_collection_name(collection)?;
    let name = index
      .get_name()
      .map(str::to_string)
      .unwrap_or_else(|| format!("idx_{}_{}", collection, index.get_fields().len()));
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
    let pipeline = AggregationPipeline::from(pipeline);
    pipeline.execute_docs(all_docs).await
  }
}

#[async_trait]
impl SchemaIntrospection for JsonProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let mut collections = Vec::new();

    let mut entries = tokio::fs::read_dir(self.collections_dir()).await?;
    while let Some(entry) = entries.next_entry().await? {
      let path = entry.path();
      if path.is_file() {
        if let Some(ext) = path.extension() {
          if ext == "json" {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
              let name = stem.to_string();
              let (document_count, size_bytes) = {
                let cache = self.cache.read().await;
                if let Some(docs) = cache.get(&name) {
                  let size = docs
                    .iter()
                    .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
                    .sum::<usize>() as u64;
                  (docs.len() as u64, size)
                } else if path.exists() {
                  match tokio::fs::read_to_string(&path).await {
                    Ok(content) => match serde_json::from_str::<Vec<Value>>(&content) {
                      Ok(docs) => {
                        let size = docs
                          .iter()
                          .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
                          .sum::<usize>() as u64;
                        (docs.len() as u64, size)
                      }
                      Err(_) => (0, content.len() as u64),
                    },
                    Err(_) => (0, 0),
                  }
                } else {
                  (0, 0)
                }
              };
              collections.push(CollectionMeta {
                name,
                document_count,
                size_bytes,
                created_at: None,
                updated_at: None,
              });
            }
          }
        }
      }
    }

    collections.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(collections)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    self.ensure_loaded(collection).await?;
    let cache = self.cache.read().await;
    if let Some(docs) = cache.get(collection) {
      if let Some(Value::Object(obj)) = docs.first() {
        let mut fields = HashMap::new();
        for (k, v) in obj {
          let field_type = match v {
            Value::Null => "null".to_string(),
            Value::Bool(_) => "boolean".to_string(),
            Value::Number(_) => "number".to_string(),
            Value::String(_) => "string".to_string(),
            Value::Array(_) => "array".to_string(),
            Value::Object(_) => "object".to_string(),
          };
          fields.insert(
            k.clone(),
            FieldInfo {
              name: k.clone(),
              field_type,
              nullable: true,
              default_value: None,
            },
          );
        }
        return Ok(CollectionSchema {
          name: collection.to_string(),
          fields,
          indexes: vec![],
          options: Default::default(),
        });
      }
    }
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields: HashMap::new(),
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    self.ensure_loaded(collection).await?;
    let cache = self.cache.read().await;
    let (document_count, size_bytes) = if let Some(docs) = cache.get(collection) {
      let size = docs
        .iter()
        .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
        .sum::<usize>() as u64;
      (docs.len() as u64, size)
    } else {
      (0, 0)
    };
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count,
      size_bytes,
      storage_size_bytes: size_bytes,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: size_bytes.checked_div(document_count).unwrap_or(0),
    })
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Ok(Vec::new())
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    Ok("json_file".to_string())
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    Ok(vec!["json_file".to_string()])
  }
}

#[async_trait]
impl AdminCommands for JsonProvider {
  async fn execute_raw(&self, _query: &str, _params: Vec<Value>) -> OrmResult<RawResult> {
    Err(OrmError::NotSupported(
      "Raw execution not supported for JSON provider".to_string(),
    ))
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    self.ensure_loaded(collection).await?;
    let mut cache = self.cache.write().await;
    cache.entry(collection.to_string()).or_insert(vec![]);
    drop(cache);
    self.flush(collection).await
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    let path = self.validated_collection_path(collection).await?;
    let mut cache = self.cache.write().await;
    cache.remove(collection);
    drop(cache);
    if path.exists() {
      tokio::fs::remove_file(&path).await?;
    }
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    let mut cache = self.cache.write().await;
    if let Some(docs) = cache.remove(from) {
      cache.insert(to.to_string(), docs);
    } else {
      return Err(OrmError::NotFound(format!(
        "Collection '{}' not found",
        from
      )));
    }
    drop(cache);

    let from_path = self.validated_collection_path(from).await?;
    let to_path = self.validated_collection_path(to).await?;

    if from_path.exists() {
      tokio::fs::rename(&from_path, &to_path).await?;
    }
    Ok(())
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    Ok("N/A".to_string())
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    Ok(ConnectionHealth {
      healthy: true,
      latency_ms: None,
      server_version: Some("N/A".to_string()),
      connected_at: None,
      pool_stats: None,
    })
  }
}

// The JSON provider writes each change straight to its files. Without a
// write buffer there is nothing to roll back, so it reports NotSupported
// rather than handing out a transaction id that cannot undo anything.
#[async_trait]
impl TransactionControl for JsonProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    let mut state = self.transaction_state.lock().await;
    if state.is_some() {
      return Err(OrmError::Transaction(
        "A transaction is already active".to_string(),
      ));
    }
    let id = TransactionId::new(uuid::Uuid::new_v4().to_string());
    // Create a backup directory for rollback
    let backup_dir = self.base_dir.join(format!(".tx_backup_{}", id.0));
    tokio::fs::create_dir_all(&backup_dir)
      .await
      .map_err(|e| OrmError::Transaction(format!("Failed to create backup dir: {}", e)))?;
    // Copy all existing .json collection files to backup
    if let Ok(mut entries) = tokio::fs::read_dir(&self.base_dir).await {
      while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
          let file_name = match path.file_name() {
            Some(name) => name,
            None => continue,
          };
          let backup_path = backup_dir.join(file_name);
          tokio::fs::copy(&path, &backup_path).await.map_err(|e| {
            OrmError::Transaction(format!("Failed to backup {}: {}", path.display(), e))
          })?;
        }
      }
    }
    *state = Some((id.clone(), backup_dir));
    Ok(id)
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let mut state = self.transaction_state.lock().await;
    match state.as_ref() {
      Some((active_id, _)) if active_id == &id => {}
      Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => return Err(OrmError::Transaction("No active transaction".to_string())),
    }
    // Remove backup directory
    if let Some((_, backup_dir)) = state.take() {
      let _ = tokio::fs::remove_dir_all(&backup_dir).await;
    }
    Ok(())
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let mut state = self.transaction_state.lock().await;
    let (_active_id, backup_dir) = match state.as_ref() {
      Some((aid, bd)) if aid == &id => (aid.clone(), bd.clone()),
      Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => return Err(OrmError::Transaction("No active transaction".to_string())),
    };
    // Restore all .json files from backup
    if backup_dir.exists() {
      // Remove current .json files
      if let Ok(mut entries) = tokio::fs::read_dir(&self.base_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
          let path = entry.path();
          if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
            let _ = tokio::fs::remove_file(&path).await;
          }
        }
      }
      // Restore from backup
      if let Ok(mut entries) = tokio::fs::read_dir(&backup_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
          let path = entry.path();
          if path.is_file() {
            let file_name = match path.file_name() {
              Some(name) => name,
              None => continue,
            };
            let target = self.base_dir.join(file_name);
            tokio::fs::copy(&path, &target).await.map_err(|e| {
              OrmError::Transaction(format!("Failed to restore {}: {}", path.display(), e))
            })?;
          }
        }
      }
      // Remove backup dir
      let _ = tokio::fs::remove_dir_all(&backup_dir).await;
    }
    *state = None;
    // Clear in-memory cache
    let mut cache = self.cache.write().await;
    cache.clear();
    let mut access = self.access_order.write().await;
    access.clear();
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.transaction_state.lock().await.is_some())
  }
}
