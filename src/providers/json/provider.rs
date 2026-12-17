use super::config::{validate_collection_name, JsonProviderConfig};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use crate::error::{OrmError, OrmResult};
use crate::provider::{IndexInfo, Storage, TransactionId};
use crate::structure::{
  blocking_violations, validate_records, StructureManifest, StructureViolationCode,
};

pub(super) type Store = Arc<RwLock<HashMap<String, Vec<Value>>>>;

// The JSON provider keeps each collection in memory as its authoritative
// state and flushes the whole collection to one file. One process owns a
// folder: a writable provider holds the store's exclusive process lock (see
// `lock`), so a second process is refused instead of silently losing the
// first one's rows on its next whole-file flush. Within a process, flushes of
// one collection are serialised and each flush is a temp-file write plus
// rename, so a crash never leaves a torn collection file.
#[derive(Clone)]
pub struct JsonProvider {
  pub(super) base_dir: PathBuf,
  pub(super) cache: Store,
  // Declared indexes, persisted to `_indexes.json` beside the collections.
  // The JSON provider scans collection arrays rather than maintaining index
  // structures, so an index is bookkeeping: it must survive create/drop and
  // be reportable, never silently discarded.
  pub(super) indexes: Arc<RwLock<HashMap<String, Vec<IndexInfo>>>>,
  // Transaction state: (transaction_id, backup_dir). None when no transaction active.
  pub(super) transaction_state: Arc<Mutex<Option<(TransactionId, PathBuf)>>>,
  // One write lock per collection: a flush holds it from snapshot to rename,
  // so two flushes of the same collection can never interleave.
  flush_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
  // Optional 3NF contract. Never set by default; see config builder.
  structure_manifest: Arc<RwLock<Option<StructureManifest>>>,
  // The store's process lock, held until this provider (and every clone) is
  // dropped. None for read-only or deliberately shared roots.
  _root_lock: Option<Arc<super::lock::RootLock>>,
}

impl JsonProvider {
  pub async fn new(base_dir: impl AsRef<Path>) -> OrmResult<Self> {
    Self::with_config(JsonProviderConfig::new(base_dir)).await
  }

  pub async fn with_config(config: JsonProviderConfig) -> OrmResult<Self> {
    tokio::fs::create_dir_all(&config.base_dir).await?;
    // Claim the store before anything reads it: a second writer must be
    // refused, never silently overwrite this one's collections.
    let root_lock = match config.root_lock {
      super::config::RootLockMode::Exclusive => Some(super::lock::acquire(&config.base_dir)?),
      super::config::RootLockMode::None => None,
    };

    // The index file lives beside the collections; a folder written by an
    // older version keeps its index file in the base directory, which is
    // still read when the new location is absent.
    let indexes_path = {
      let data_dir = config.base_dir.join("data");
      if data_dir.is_dir() {
        data_dir.join("_indexes.json")
      } else {
        config.base_dir.join("_indexes.json")
      }
    };
    let legacy_indexes_path = config.base_dir.join("_indexes.json");
    let read_path = if indexes_path.exists() {
      Some(indexes_path)
    } else if legacy_indexes_path.exists() {
      Some(legacy_indexes_path)
    } else {
      None
    };
    let indexes = match read_path {
      Some(path) => {
        let content = tokio::fs::read_to_string(&path).await?;
        match serde_json::from_str::<HashMap<String, Vec<IndexInfo>>>(&content) {
          Ok(indexes) => indexes,
          Err(error) => {
            // Never silently discard: keep the unreadable file under a name
            // the provider does not overwrite, and start from empty.
            let corrupt = path.with_extension("json.corrupt");
            let _ = tokio::fs::rename(&path, &corrupt).await;
            tracing::warn!(
              "corrupt index file {} ({error}); moved to {}",
              path.display(),
              corrupt.display()
            );
            HashMap::new()
          }
        }
      }
      None => HashMap::new(),
    };

    Ok(Self {
      base_dir: config.base_dir,
      cache: Arc::new(RwLock::new(HashMap::new())),
      indexes: Arc::new(RwLock::new(indexes)),
      transaction_state: Arc::new(Mutex::new(None)),
      flush_locks: Arc::new(Mutex::new(HashMap::new())),
      structure_manifest: Arc::new(RwLock::new(config.structure_manifest)),
      _root_lock: root_lock,
    })
  }

  // Beside the collections they describe (the base directory when there is
  // no data/ subdirectory).
  pub(super) fn indexes_path(&self) -> PathBuf {
    self.collections_dir().join("_indexes.json")
  }

  pub(super) async fn persist_indexes(&self) -> OrmResult<()> {
    let indexes = self.indexes.read().await;
    let content = serde_json::to_string_pretty(&*indexes)?;
    let path = self.indexes_path();
    if let Some(parent) = path.parent() {
      tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(path, content).await?;
    Ok(())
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
    w.entry(collection.to_string()).or_insert(records);
    Ok(())
  }

  // Write one collection to disk atomically and one flush at a time.
  //
  // The cache is the source of truth, so a flush snapshots it under the read
  // lock, writes to a sibling temp file and renames it over the collection
  // file: a crash leaves either the old file or the new one, never a torn
  // collection. The per-collection lock spans snapshot and rename so two
  // flushes of the same collection cannot interleave.
  pub(crate) async fn flush(&self, collection: &str) -> OrmResult<()> {
    let lock = {
      let mut locks = self.flush_locks.lock().await;
      locks.entry(collection.to_string()).or_default().clone()
    };
    let _guard = lock.lock().await;

    let r = self.cache.read().await;
    let Some(records) = r.get(collection) else {
      return Ok(());
    };
    let path = self.validated_collection_path(collection).await?;
    let json_str = serde_json::to_string_pretty(records)?;

    if let Some(parent) = path.parent() {
      tokio::fs::create_dir_all(parent).await?;
    }
    let tmp_path = path.with_extension(format!("json.tmp-{}", uuid::Uuid::new_v4()));
    let written = async {
      tokio::fs::write(&tmp_path, json_str).await?;
      tokio::fs::rename(&tmp_path, &path).await
    }
    .await;
    if written.is_err() {
      let _ = tokio::fs::remove_file(&tmp_path).await;
    }
    written.map_err(Into::into)
  }

  pub(super) fn id_of(doc: &Value) -> Option<&str> {
    crate::utils::get_document_id(doc)
  }

  pub async fn clear_cache(&self) -> OrmResult<()> {
    let mut cache = self.cache.write().await;
    cache.clear();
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
