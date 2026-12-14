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
