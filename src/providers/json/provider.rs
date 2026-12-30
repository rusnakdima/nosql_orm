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

pub(super) type Records = RwLock<HashMap<String, Vec<Value>>>;
pub(super) type Store = Arc<Records>;
pub(super) type WriteLocks = Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>;

pub(super) struct Snapshot {
  pub(super) _permit: Option<tokio::sync::OwnedRwLockWriteGuard<()>>,
  pub(super) id: TransactionId,
  pub(super) dir: PathBuf,
  pub(super) source: PathBuf,
  // Byte length and a process-local checksum for each saved collection.
  pub(super) files: BTreeMap<std::ffi::OsString, (u64, u64)>,
}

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
  pub(super) transaction_state: Arc<Mutex<Option<Snapshot>>>,
  // One write lock per collection: a flush holds it from snapshot to rename,
  // so two flushes of the same collection can never interleave.
  flush_locks: WriteLocks,
  // Optional 3NF contract. Never set by default; see config builder.
  structure_manifest: Arc<RwLock<Option<StructureManifest>>>,
  // The store's process lock, held until this provider (and every clone) is
  // dropped. None for read-only or deliberately shared roots.
  pub(super) root_lock: Option<Arc<super::lock::RootLock>>,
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

    let data = config.base_dir.join("data");
    super::batch::recover(
      if data.is_dir() {
        &data
      } else {
        &config.base_dir
      },
      root_lock.as_ref(),
    )
    .await?;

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
      cache: root_lock
        .as_ref()
        .map(|lock| lock.records())
        .unwrap_or_default(),
      indexes: Arc::new(RwLock::new(indexes)),
      transaction_state: Arc::new(Mutex::new(None)),
      flush_locks: root_lock
        .as_ref()
        .map(|lock| lock.writes.clone())
        .unwrap_or_default(),
      structure_manifest: Arc::new(RwLock::new(config.structure_manifest)),
      root_lock,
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
    // Never cache a partially installed collection after a failed rollback.
    super::batch::require_recovered(&self.collections_dir())?;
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

  // A snapshot covers the whole folder. An independent provider must not
  // acknowledge writes that the snapshot owner could subsequently undo.
  pub(super) async fn write_permit(
    &self,
  ) -> OrmResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
    let permit = match &self.root_lock {
      Some(root) if self.transaction_state.lock().await.is_none() => {
        Some(root.snapshot_gate.clone().try_read_owned().map_err(|_| {
          OrmError::Transaction(
            "Another JSON transaction is active. Retry after it completes.".into(),
          )
        })?)
      }
      _ => None,
    };
    super::batch::require_recovered(&self.collections_dir())?;
    Ok(permit)
  }

  // Serialize read-modify-write, including validation, across provider clones.
  pub(super) async fn write_lock(
    &self,
    collection: &str,
  ) -> OrmResult<tokio::sync::OwnedMutexGuard<()>> {
    validate_collection_name(collection)?;
    let lock = {
      let mut locks = self.flush_locks.lock().await;
      locks.entry(collection.to_string()).or_default().clone()
    };
    Ok(lock.lock_owned().await)
  }

  pub(crate) async fn flush(&self, collection: &str) -> OrmResult<()> {
    let guard = self.write_lock(collection).await?;
    self
      .commit_records(collection, guard, |rows| Ok(((), rows.is_some())))
      .await
  }

  // Stage with the existing private mode from creation, even before rename.
  // New files retain each write path's historical umask-filtered default.
  pub(super) fn replacement_options(
    metadata: Option<&std::fs::Metadata>,
    new_mode: u32,
  ) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
      options.mode(metadata.map_or(new_mode, |m| m.permissions().mode() & 0o777));
    }
    #[cfg(not(unix))]
    let _ = (metadata, new_mode);
    options
  }

  // Stage a single collection. Publish it to readers only after rename succeeds.
  // The blocking job owns both guards so cancelling the caller cannot separate
  // the rename from cache publication or allow a retry to overtake the writer.
  pub(super) async fn commit_records<T>(
    &self,
    collection: &str,
    guard: tokio::sync::OwnedMutexGuard<()>,
    edit: impl FnOnce(Option<&mut Vec<Value>>) -> OrmResult<(T, bool)> + Send,
  ) -> OrmResult<T> {
    let path = self.validated_collection_path(collection).await?;
    let permit = self.write_permit().await?;
    let mut cache = self.cache.clone().write_owned().await;
    let mut staged = cache.get(collection).cloned();
    let (result, changed) = edit(staged.as_mut())?;
    if !changed {
      return Ok(result);
    }
    let rows = staged.ok_or_else(|| OrmError::NotFound(collection.into()))?;
    let name = collection.to_owned();
    let root_lock = self.root_lock.clone();
    tokio::task::spawn_blocking(move || -> OrmResult<()> {
      let _permit = permit;
      let _root_lock = root_lock;
      let _guard = guard;
      if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
      }
      let tmp = path.with_extension(format!("json.tmp-{}", uuid::Uuid::new_v4()));
      let metadata = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && !meta.permissions().readonly() => Some(meta),
        Ok(_) => return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
      };
      let mut file = Self::replacement_options(metadata.as_ref(), 0o666).open(&tmp)?;
      let written = (|| -> OrmResult<()> {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(&mut file);
        serde_json::to_writer_pretty(&mut out, &rows)?;
        out.flush()?;
        drop(out);
        drop(file);
        std::fs::rename(&tmp, &path)?;
        Ok(())
      })();
      if let Err(error) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
      }
      cache.insert(name, rows);
      Ok(())
    })
    .await
    .map_err(|e| OrmError::Transaction(format!("JSON write task failed: {e}")))??;
    Ok(result)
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
