use super::provider::JsonProvider;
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
    let id = TransactionId::new(uuid::Uuid::new_v4().to_string());
    // Create a backup directory for rollback
    let backup_dir = self.base_dir.join(format!(".tx_backup_{}", id.0));
    tokio::fs::create_dir_all(&backup_dir)
      .await
      .map_err(|e| OrmError::Transaction(format!("Failed to create backup dir: {}", e)))?;

    // Snapshot the directory the provider actually writes collections to.
    let collections_dir = self.collections_dir();
    let mut entries = tokio::fs::read_dir(&collections_dir)
      .await
      .map_err(|e| OrmError::Transaction(format!("Failed to read collections: {}", e)))?;
    while let Some(entry) = entries
      .next_entry()
      .await
      .map_err(|e| OrmError::Transaction(format!("Failed to read collections: {}", e)))?
    {
      let path = entry.path();
      if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
        let Some(file_name) = path.file_name() else {
          continue;
        };
        let backup_path = backup_dir.join(file_name);
        tokio::fs::copy(&path, &backup_path).await.map_err(|e| {
          OrmError::Transaction(format!("Failed to backup {}: {}", path.display(), e))
        })?;
      }
    }
    // The index file lives in base_dir, which may differ from collections_dir.
    let indexes_path = self.indexes_path();
    if collections_dir != self.base_dir && indexes_path.exists() {
      tokio::fs::copy(&indexes_path, backup_dir.join("_indexes.json"))
        .await
        .map_err(|e| {
          OrmError::Transaction(format!(
            "Failed to backup {}: {}",
            indexes_path.display(),
            e
          ))
        })?;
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
    // Restore the snapshot taken by begin_transaction.
    if backup_dir.exists() {
      let mut backup_names: std::collections::HashSet<std::ffi::OsString> =
        std::collections::HashSet::new();
      if let Ok(mut entries) = tokio::fs::read_dir(&backup_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
          if entry.path().is_file() {
            backup_names.insert(entry.file_name());
          }
        }
      }

      // Remove collection files created after the snapshot, then put the
      // snapshot back in place. Files that existed before are overwritten.
      let collections_dir = self.collections_dir();
      if let Ok(mut entries) = tokio::fs::read_dir(&collections_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
          let path = entry.path();
          if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("json")
            && !backup_names.contains(&entry.file_name())
          {
            tokio::fs::remove_file(&path).await.map_err(|e| {
              OrmError::Transaction(format!("Failed to remove {}: {}", path.display(), e))
            })?;
          }
        }
      }

      for name in &backup_names {
        let source = backup_dir.join(name);
        // When collections live in base_dir the snapshot holds the index file
        // too, so a plain restore covers it. Otherwise the index file belongs
        // to base_dir and is restored there separately.
        let target = if name == "_indexes.json" && collections_dir != self.base_dir {
          self.indexes_path()
        } else {
          collections_dir.join(name)
        };
        tokio::fs::copy(&source, &target).await.map_err(|e| {
          OrmError::Transaction(format!("Failed to restore {}: {}", source.display(), e))
        })?;
      }

      // An index file created inside the transaction (no snapshot entry) is
      // rolled back too.
      let indexes_path = self.indexes_path();
      if collections_dir != self.base_dir
        && indexes_path.exists()
        && !backup_names.contains(&std::ffi::OsString::from("_indexes.json"))
      {
        let _ = tokio::fs::remove_file(&indexes_path).await;
      }

      // Remove backup dir
      let _ = tokio::fs::remove_dir_all(&backup_dir).await;
    }
    *state = None;
    // Clear in-memory cache and reload the index map from the restored files.
    let mut cache = self.cache.write().await;
    cache.clear();
    let indexes_path = self.indexes_path();
    let indexes = if indexes_path.exists() {
      let content = tokio::fs::read_to_string(&indexes_path)
        .await
        .unwrap_or_default();
      serde_json::from_str(&content).unwrap_or_default()
    } else {
      Default::default()
    };
    *self.indexes.write().await = indexes;
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.transaction_state.lock().await.is_some())
  }
}
