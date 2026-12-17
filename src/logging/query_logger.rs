use crate::error::OrmResult;
use crate::provider::{IndexInfo, Storage};
use crate::query::Filter;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::RwLock;

// A Storage wrapper that traces every operation it forwards.
//
// Lines are emitted at `debug` level on the `nosql_orm::query` target, so they
// appear when the application enables that level and cost nothing otherwise.
#[derive(Clone)]
pub struct QueryLogger<P> {
  inner: P,
  enabled: Arc<RwLock<bool>>,
}

impl<P> QueryLogger<P> {
  pub fn new(inner: P) -> Self {
    Self {
      inner,
      enabled: Arc::new(RwLock::new(true)),
    }
  }

  pub async fn enable(&self) {
    *self.enabled.write().await = true;
  }

  pub async fn disable(&self) {
    *self.enabled.write().await = false;
  }

  pub async fn is_enabled(&self) -> bool {
    *self.enabled.read().await
  }

  async fn log_query(&self, operation: &str, collection: &str, filter: Option<&Filter>) {
    if !self.is_enabled().await {
      return;
    }
    match filter {
      Some(filter) => tracing::debug!(
        target: "nosql_orm::query",
        "query {} collection={} filter={:?}",
        operation,
        collection,
        filter
      ),
      None => tracing::debug!(
        target: "nosql_orm::query",
        "query {} collection={}",
        operation,
        collection
      ),
    }
  }

  async fn log_result(&self, operation: &str, collection: &str, count: usize) {
    if !self.is_enabled().await {
      return;
    }
    tracing::debug!(
      target: "nosql_orm::query",
      "result {} collection={} count={}",
      operation,
      collection,
      count
    );
  }
}

#[async_trait::async_trait]
impl<P: Storage> Storage for QueryLogger<P> {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    self.log_query("INSERT", collection, None).await;
    self.inner.insert(collection, doc).await
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.log_query("FIND_BY_ID", collection, None).await;
    let result = self.inner.find_by_id(collection, id).await;
    if let Ok(ref doc) = result {
      self
        .log_result("FIND_BY_ID", collection, usize::from(doc.is_some()))
        .await;
    }
    result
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
    self.log_query("FIND_MANY", collection, filter).await;
    let result = self
      .inner
      .find_many(collection, filter, skip, limit, sort_by, sort_asc)
      .await;
    if let Ok(ref docs) = result {
      self.log_result("FIND_MANY", collection, docs.len()).await;
    }
    result
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    self.log_query("UPDATE", collection, None).await;
    self.inner.update(collection, id, doc).await
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    self.log_query("PATCH", collection, None).await;
    self.inner.patch(collection, id, patch).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self.log_query("DELETE", collection, None).await;
    self.inner.delete(collection, id).await
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    self
      .log_query("DELETE_MANY", collection, filter.as_ref())
      .await;
    let result = self.inner.delete_many(collection, filter).await;
    if let Ok(count) = result {
      self.log_result("DELETE_MANY", collection, count).await;
    }
    result
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    self
      .log_query("UPDATE_MANY", collection, filter.as_ref())
      .await;
    let result = self.inner.update_many(collection, filter, updates).await;
    if let Ok(count) = result {
      self.log_result("UPDATE_MANY", collection, count).await;
    }
    result
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self.log_query("COUNT", collection, filter).await;
    self.inner.count(collection, filter).await
  }

  async fn exists(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self.log_query("EXISTS", collection, None).await;
    self.inner.exists(collection, id).await
  }

  async fn find_all(&self, collection: &str) -> OrmResult<Vec<Value>> {
    self.log_query("FIND_ALL", collection, None).await;
    let result = self.inner.find_all(collection).await;
    if let Ok(ref docs) = result {
      self.log_result("FIND_ALL", collection, docs.len()).await;
    }
    result
  }

  async fn find_all_typed<T: serde::de::DeserializeOwned + Send>(
    &self,
    collection: &str,
  ) -> OrmResult<Vec<T>> {
    self.log_query("FIND_ALL_TYPED", collection, None).await;
    self.inner.find_all_typed(collection).await
  }

  async fn create_index(
    &self,
    collection: &str,
    index: &crate::nosql_index::NosqlIndex,
  ) -> OrmResult<()> {
    self.log_query("CREATE_INDEX", collection, None).await;
    self.inner.create_index(collection, index).await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    self.log_query("DROP_INDEX", collection, None).await;
    self.inner.drop_index(collection, index_name).await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.log_query("LIST_INDEXES", collection, None).await;
    self.inner.list_indexes(collection).await
  }

  fn capabilities(&self) -> crate::provider::ProviderCapabilities {
    self.inner.capabilities()
  }
}
