use super::config::{validate_collection_name, JsonCacheConfig, JsonProviderConfig};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use crate::error::{OrmError, OrmResult};
use crate::provider::{IndexInfo, Storage, TransactionId};
use crate::structure::{
  blocking_violations, validate_records, StructureManifest, StructureViolationCode,
};

pub(super) type Store = Arc<RwLock<HashMap<String, Vec<Value>>>>;

#[derive(Clone)]
pub struct JsonProvider {
  pub(super) base_dir: PathBuf,
  pub(super) cache: Store,
  cache_config: JsonCacheConfig,
  pub(super) access_order: Arc<RwLock<HashMap<String, VecDeque<String>>>>,
  // Declared indexes, persisted to `_indexes.json` beside the collections.
  // The JSON provider scans collection arrays rather than maintaining index
  // structures, so an index is bookkeeping: it must survive create/drop and
  // be reportable, never silently discarded.
  pub(super) indexes: Arc<RwLock<HashMap<String, Vec<IndexInfo>>>>,
  // Transaction state: (transaction_id, backup_dir). None when no transaction active.
  pub(super) transaction_state: Arc<Mutex<Option<(TransactionId, PathBuf)>>>,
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

  pub(super) async fn persist_indexes(&self) -> OrmResult<()> {
    let indexes = self.indexes.read().await;
    let content = serde_json::to_string_pretty(&*indexes)?;
    tokio::fs::write(self.indexes_path(), content).await?;
    Ok(())
  }

  pub(super) async fn evict_if_needed(&self, collection: &str) {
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

  pub(super) fn collections_dir(&self) -> PathBuf {
    let data_dir = self.base_dir.join("data");
    if data_dir.is_dir() {
      return data_dir;
    }
    self.base_dir.clone()
  }

  pub(crate) fn collection_path(&self, collection: &str) -> PathBuf {
    self.collections_dir().join(format!("{}.json", collection))
  }

  pub(super) async fn validated_collection_path(&self, collection: &str) -> OrmResult<PathBuf> {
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

  pub(super) async fn track_access(&self, collection: &str, id: &str) {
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

  pub(super) fn id_of(doc: &Value) -> Option<&str> {
    crate::utils::get_document_id(doc)
  }

  // Pure patch application, shared by the read-then-validate patch path.
  pub(super) fn apply_patch(mut base: Value, patch: Value) -> Value {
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
  pub(super) async fn validate_manifest_write(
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
