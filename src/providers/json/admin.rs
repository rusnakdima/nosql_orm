use super::provider::{JsonProvider, Snapshot};
use async_trait::async_trait;
use serde_json::Value;

use crate::error::{OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionSchema, ConnectionHealth, RawResult, TransactionControl, TransactionId,
};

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
    let _permit = self.write_permit().await?;
    self.ensure_loaded(collection).await?;
    let mut cache = self.cache.write().await;
    cache.entry(collection.to_string()).or_insert(vec![]);
    drop(cache);
    // A re-created collection starts without stale index declarations.
    let removed = self.indexes.write().await.remove(collection).is_some();
    if removed {
      self.persist_indexes().await?;
    }
    self.flush(collection).await
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    let _permit = self.write_permit().await?;
    let path = self.validated_collection_path(collection).await?;
    let mut cache = self.cache.write().await;
    cache.remove(collection);
    drop(cache);
    // Index declarations describe the collection; they go with it.
    let removed = self.indexes.write().await.remove(collection).is_some();
    if removed {
      self.persist_indexes().await?;
    }
    if path.exists() {
      tokio::fs::remove_file(&path).await?;
    }
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    let _permit = self.write_permit().await?;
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

    // Index declarations follow the collection under its new name.
    {
      let mut indexes = self.indexes.write().await;
      if let Some(list) = indexes.remove(from) {
        let moved: Vec<_> = list
          .into_iter()
          .map(|mut info| {
            info.collection = to.to_string();
            info
          })
          .collect();
        indexes.insert(to.to_string(), moved);
      }
    }
    self.persist_indexes().await?;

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

// Detect accidental changes to same-size backups before restoring any files.
// This checksum never leaves the active transaction and is not authentication.
async fn snapshot_checksum(path: &std::path::Path) -> OrmResult<u64> {
  use std::hash::{DefaultHasher, Hasher};
  use tokio::io::AsyncReadExt;

  let mut file = tokio::fs::File::open(path).await?;
  let mut hash = DefaultHasher::new();
  let mut buffer = vec![0; 64 * 1024];
  loop {
    let n = file.read(&mut buffer).await?;
    if n == 0 {
      return Ok(hash.finish());
    }
    hash.write(&buffer[..n]);
  }
}

// The JSON provider writes each change straight to its files, so a
// transaction is implemented as a whole-file snapshot: begin copies every
// collection file (wherever collections_dir puts them) plus the index file,
// and rollback restores that snapshot and drops anything created since.
//
// The snapshot copies whole files, so its cost grows with the data set; it is
// meant for short, rarely used units of work, not bulk imports.
#[async_trait]
impl TransactionControl for JsonProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    let mut state = self.transaction_state.lock().await;
    if state.is_some() {
      return Err(OrmError::Transaction(
        "A transaction is already active".to_string(),
      ));
    }
    let permit = self
      .root_lock
      .as_ref()
      .map(|root| {
        root.snapshot_gate.clone().try_write_owned().map_err(|_| {
          OrmError::Transaction("JSON store busy. Retry after the current write completes.".into())
        })
      })
      .transpose()?;
    let collections_dir = self.collections_dir();
    super::batch::require_recovered(&collections_dir)?;
    let id = TransactionId::new(uuid::Uuid::new_v4().to_string());
    // Create a backup directory for rollback
    let backup_dir = self.base_dir.join(format!(".tx_backup_{}", id.0));
    tokio::fs::create_dir(&backup_dir)
      .await
      .map_err(|e| OrmError::Transaction(format!("Failed to create backup dir: {}", e)))?;

    let _cache = self.cache.read().await;
    // Snapshot the directory the provider actually writes collections to.
    let capture = async {
      let mut files = std::collections::BTreeMap::new();
      let mut entries = tokio::fs::read_dir(&collections_dir)
        .await
        .map_err(|e| OrmError::Transaction(format!("Failed to read collections: {}", e)))?;
      while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| OrmError::Transaction(format!("Failed to read collections: {}", e)))?
      {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json")
          && entry.file_type().await?.is_file()
        {
          let Some(file_name) = path.file_name() else {
            continue;
          };
          let backup_path = backup_dir.join(file_name);
          let len = tokio::fs::copy(&path, &backup_path).await.map_err(|e| {
            OrmError::Transaction(format!("Failed to backup {}: {}", path.display(), e))
          })?;
          files.insert(file_name.to_owned(), (len, snapshot_checksum(&path).await?));
        }
      }
      Ok::<_, OrmError>(files)
    }
    .await;
    let files = match capture {
      Ok(files) => files,
      Err(error) => {
        // No transaction owns these copies yet. Remove only the directory
        // created by this attempt, never an active transaction's backup.
        if let Err(cleanup) = tokio::fs::remove_dir_all(&backup_dir).await {
          return Err(OrmError::Transaction(format!(
            "{error}. Failed to discard partial snapshot: {cleanup}"
          )));
        }
        return Err(error);
      }
    };
    // indexes_path() is inside collections_dir(), so its JSON is included.
    *state = Some(Snapshot {
      _permit: permit,
      id: id.clone(),
      dir: backup_dir,
      source: collections_dir,
      files,
    });
    Ok(id)
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let mut state = self.transaction_state.lock().await;
    match state.as_ref() {
      Some(snapshot) if snapshot.id == id => {}
      Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => return Err(OrmError::Transaction("No active transaction".to_string())),
    }
    // Remove backup directory
    if let Some(snapshot) = state.take() {
      let _ = tokio::fs::remove_dir_all(&snapshot.dir).await;
    }
    Ok(())
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let mut state = self.transaction_state.lock().await;
    let snapshot = match state.as_ref() {
      Some(snapshot) if snapshot.id == id => snapshot,
      Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => return Err(OrmError::Transaction("No active transaction".to_string())),
    };
    // Never infer which files were new from a possibly incomplete backup.
    // Keep the transaction active on failure so the caller can retry.
    let mut cache = self.cache.write().await;
    if self.collections_dir() != snapshot.source
      || !tokio::fs::symlink_metadata(&snapshot.dir).await?.is_dir()
    {
      return Err(OrmError::Transaction(
        "JSON transaction directory changed".into(),
      ));
    }
    let mut entries = tokio::fs::read_dir(&snapshot.dir).await?;
    let mut actual = std::collections::BTreeMap::new();
    while let Some(entry) = entries.next_entry().await? {
      let meta = tokio::fs::symlink_metadata(entry.path()).await?;
      if !meta.is_file() {
        return Err(OrmError::Transaction("Unexpected snapshot entry".into()));
      }
      actual.insert(
        entry.file_name(),
        (meta.len(), snapshot_checksum(&entry.path()).await?),
      );
    }
    if actual != snapshot.files {
      return Err(OrmError::Transaction(
        "Incomplete or modified JSON transaction snapshot".into(),
      ));
    }
    let indexes = if snapshot
      .files
      .contains_key(std::ffi::OsStr::new("_indexes.json"))
    {
      let content = tokio::fs::read(snapshot.dir.join("_indexes.json")).await?;
      serde_json::from_slice(&content)?
    } else {
      Default::default()
    };
    let collections_dir = &snapshot.source;
    let mut entries = tokio::fs::read_dir(collections_dir).await?;
    let mut created = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
      let path = entry.path();
      if path.extension().and_then(|e| e.to_str()) != Some("json") {
        continue;
      }
      // Validate every existing destination before restoring the first one.
      // A missing file is legitimate after a transactional drop or rename.
      let original = snapshot.files.contains_key(&entry.file_name());
      if !entry.file_type().await?.is_file() {
        if original {
          return Err(OrmError::Transaction("Invalid JSON rollback target".into()));
        }
      } else if !original {
        created.push(path);
      }
    }
    // Drain cached state before touching disk, even if a later restore fails.
    cache.clear();
    for name in snapshot.files.keys() {
      let source = snapshot.dir.join(name);
      let target = collections_dir.join(name);
      // A failed update can leave the original readable but non-replaceable.
      // Do not let that prevent removal of a new, uncommitted event.
      if let Ok(meta) = tokio::fs::symlink_metadata(&target).await {
        if !meta.is_file() {
          return Err(OrmError::Transaction("Invalid JSON rollback target".into()));
        }
        if meta.len() == snapshot.files[name].0
          && tokio::fs::read(&source).await? == tokio::fs::read(&target).await?
        {
          continue;
        }
      }
      let tmp = target.with_extension(format!("json.tmp-{}", uuid::Uuid::new_v4()));
      let restore = async {
        tokio::fs::copy(&source, &tmp).await?;
        tokio::fs::rename(&tmp, &target).await
      }
      .await;
      if let Err(error) = restore {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(OrmError::Transaction(format!(
          "Failed to restore {}: {error}",
          source.display()
        )));
      }
    }
    for path in created {
      tokio::fs::remove_file(path).await?;
    }
    *self.indexes.write().await = indexes;
    let _ = tokio::fs::remove_dir_all(&snapshot.dir).await;
    *state = None;
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.transaction_state.lock().await.is_some())
  }
}
