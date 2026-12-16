use crate::admin_types::{
  CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, IndexInfo, RawResult,
};
use crate::error::{OrmError, OrmResult};
use async_trait::async_trait;
use serde_json::Value;

#[async_trait]
pub trait SchemaIntrospection: Send + Sync + Clone + 'static {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>>;
  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema>;
  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats>;
  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>>;
  async fn get_database_name(&self) -> OrmResult<String>;
  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    Err(OrmError::NotSupported(
      "list_databases not implemented".to_string(),
    ))
  }
}

#[async_trait]
pub trait AdminCommands: Send + Sync + Clone + 'static {
  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult>;
  async fn create_collection(&self, name: &str, schema: Option<CollectionSchema>) -> OrmResult<()>;
  async fn drop_collection(&self, name: &str) -> OrmResult<()>;
  async fn rename_collection(&self, old_name: &str, new_name: &str) -> OrmResult<()>;
  async fn get_server_version(&self) -> OrmResult<String>;
  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth>;
}
