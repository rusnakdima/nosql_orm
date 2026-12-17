use async_trait::async_trait;
use serde_json::Value;

use crate::error::{OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionSchema, ConnectionHealth, RawResult, TransactionControl, TransactionId,
};
use crate::providers::kv_common::validate_collection_name;

use super::storage::collection_path;
use super::JsonTreeProvider;

// AdminCommands
#[async_trait]
impl AdminCommands for JsonTreeProvider {
  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    validate_collection_name(collection)?;
    let dir = collection_path(&self.base_dir, collection)?;
    if dir.exists() {
      std::fs::remove_dir_all(&dir).map_err(OrmError::Io)?;
    }
    let mut w = self.cache.write().await;
    w.remove(collection);
    Ok(())
  }
  async fn rename_collection(&self, old: &str, new: &str) -> OrmResult<()> {
    validate_collection_name(old)?;
    validate_collection_name(new)?;
    let old_dir = collection_path(&self.base_dir, old)?;
    let new_dir = collection_path(&self.base_dir, new)?;
    if old_dir.exists() {
      if let Some(parent) = new_dir.parent() {
        std::fs::create_dir_all(parent).map_err(OrmError::Io)?;
      }
      std::fs::rename(&old_dir, &new_dir).map_err(OrmError::Io)?;
    }
    let mut w = self.cache.write().await;
    if let Some(v) = w.remove(old) {
      w.insert(new.to_string(), v);
    }
    Ok(())
  }
  async fn execute_raw(&self, _sql: &str, _params: Vec<Value>) -> OrmResult<RawResult> {
    Err(OrmError::NotSupported(
      "execute_raw not supported".to_string(),
    ))
  }
  async fn create_collection(
    &self,
    name: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    validate_collection_name(name)?;
    let dir = collection_path(&self.base_dir, name)?;
    std::fs::create_dir_all(&dir).map_err(OrmError::Io)?;
    Ok(())
  }
  async fn get_server_version(&self) -> OrmResult<String> {
    Ok("json-tree".to_string())
  }
  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    Ok(ConnectionHealth {
      healthy: true,
      latency_ms: None,
      server_version: None,
      connected_at: None,
      pool_stats: None,
    })
  }
}

// The JSON tree provider also persists per call; it has no write buffer to
// commit or roll back.
#[async_trait]
impl TransactionControl for JsonTreeProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    Err(OrmError::NotSupported(
      "the JSON tree provider cannot open a transaction: writes are persisted per call".to_string(),
    ))
  }
  async fn commit_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the JSON tree provider cannot commit a transaction".to_string(),
    ))
  }
  async fn rollback_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the JSON tree provider cannot roll back a transaction".to_string(),
    ))
  }
  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(false)
  }
}
