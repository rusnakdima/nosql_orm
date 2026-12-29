use super::administration::{AdminCommands, SchemaIntrospection};
use super::capabilities::{Capability, ProviderCapabilities};
use super::storage::Storage;
use super::transactions::TransactionControl;
use crate::admin_types::{
  CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, IndexInfo, RawResult,
  TransactionId,
};
use crate::error::{OrmError, OrmResult};
use crate::events::watch::ChangeFeed;
use crate::nosql_index::NosqlIndex;
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

// Object-safe transaction handle handed out by a `StorageBackend`.
//
// `TransactionControl` itself is not object-safe (its `transaction` helper is
// generic, and `Clone` is a supertrait), so the bridge speaks this narrower
// trait instead.
#[async_trait]
pub trait TransactionBackend: Send + Sync {
  async fn begin(&self) -> OrmResult<TransactionId>;
  async fn commit(&self, id: TransactionId) -> OrmResult<()>;
  async fn rollback(&self, id: TransactionId) -> OrmResult<()>;
  async fn is_active(&self) -> OrmResult<bool>;
}

// Private adapter: the handle traits are implemented for a wrapper, not for
// every provider, so bringing them into scope never makes a provider's own
// `AdminCommands`/`TransactionControl` calls ambiguous.
struct TransactionHandle<P>(P);

#[async_trait]
impl<P> TransactionBackend for TransactionHandle<P>
where
  P: TransactionControl,
{
  async fn begin(&self) -> OrmResult<TransactionId> {
    TransactionControl::begin_transaction(&self.0).await
  }

  async fn commit(&self, id: TransactionId) -> OrmResult<()> {
    TransactionControl::commit_transaction(&self.0, id).await
  }

  async fn rollback(&self, id: TransactionId) -> OrmResult<()> {
    TransactionControl::rollback_transaction(&self.0, id).await
  }

  async fn is_active(&self) -> OrmResult<bool> {
    TransactionControl::is_transaction_active(&self.0).await
  }
}

// Object-safe administration handle handed out by a `StorageBackend`.
// `AdminCommands` and `SchemaIntrospection` are not object-safe because
// `Clone` is one of their supertraits.
#[async_trait]
pub trait AdminBackend: Send + Sync {
  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult>;
  async fn create_collection(&self, name: &str, schema: Option<CollectionSchema>) -> OrmResult<()>;
  async fn drop_collection(&self, name: &str) -> OrmResult<()>;
  async fn rename_collection(&self, old_name: &str, new_name: &str) -> OrmResult<()>;
  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema>;
  async fn collection_stats(&self, collection: &str) -> OrmResult<CollectionStats>;
  async fn database_name(&self) -> OrmResult<String>;
  async fn server_version(&self) -> OrmResult<String>;
  async fn health(&self) -> OrmResult<ConnectionHealth>;
}

struct AdminHandle<P>(P);

#[async_trait]
impl<P> AdminBackend for AdminHandle<P>
where
  P: AdminCommands + SchemaIntrospection,
{
  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    AdminCommands::execute_raw(&self.0, sql, params).await
  }

  async fn create_collection(&self, name: &str, schema: Option<CollectionSchema>) -> OrmResult<()> {
    AdminCommands::create_collection(&self.0, name, schema).await
  }

  async fn drop_collection(&self, name: &str) -> OrmResult<()> {
    AdminCommands::drop_collection(&self.0, name).await
  }

  async fn rename_collection(&self, old_name: &str, new_name: &str) -> OrmResult<()> {
    AdminCommands::rename_collection(&self.0, old_name, new_name).await
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    SchemaIntrospection::describe_collection(&self.0, collection).await
  }

  async fn collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    SchemaIntrospection::get_collection_stats(&self.0, collection).await
  }

  async fn database_name(&self) -> OrmResult<String> {
    SchemaIntrospection::get_database_name(&self.0).await
  }

  async fn server_version(&self) -> OrmResult<String> {
    AdminCommands::get_server_version(&self.0).await
  }

  async fn health(&self) -> OrmResult<ConnectionHealth> {
    AdminCommands::health_check_detailed(&self.0).await
  }
}

#[async_trait]
pub trait StorageBackend: Send + Sync {
  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>>;

  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value>;

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value>;

  /// Compare the original row and update it atomically, or refuse the operation.
  async fn update_if_unchanged(
    &self,
    _collection: &str,
    _id: &str,
    _expected: &Value,
    _doc: Value,
  ) -> OrmResult<Value> {
    Err(OrmError::NotSupported("Conditional row updates".into()))
  }

  async fn delete_if_unchanged(
    &self,
    _collection: &str,
    _id: &str,
    _expected: &Value,
  ) -> OrmResult<bool> {
    Err(OrmError::NotSupported("Conditional row deletes".into()))
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool>;

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64>;

  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>>;

  async fn list_databases(&self) -> OrmResult<Vec<String>>;

  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult>;

  async fn health(&self) -> OrmResult<ConnectionHealth>;

  // The methods below are not part of the original narrow backend contract.
  // Their defaults are NotSupported so a backend never claims work it does not
  // do; the blanket impl below forwards each one to the concrete provider.
  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    let filter = Filter::Eq("id".to_string(), Value::String(id.to_string()));
    let mut rows = self
      .find_many(collection, Some(&filter), None, Some(1), None, true)
      .await?;
    Ok(rows.pop())
  }

  async fn patch(&self, _collection: &str, _id: &str, _patch: Value) -> OrmResult<Value> {
    Err(OrmError::NotSupported(
      "patch is not supported by this backend".to_string(),
    ))
  }

  async fn update_many(
    &self,
    _collection: &str,
    _filter: Option<Filter>,
    _updates: Value,
  ) -> OrmResult<usize> {
    Err(OrmError::NotSupported(
      "update_many is not supported by this backend".to_string(),
    ))
  }

  async fn delete_many(&self, _collection: &str, _filter: Option<Filter>) -> OrmResult<usize> {
    Err(OrmError::NotSupported(
      "delete_many is not supported by this backend".to_string(),
    ))
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "indexes are not supported by this backend".to_string(),
    ))
  }

  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "indexes are not supported by this backend".to_string(),
    ))
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(OrmError::NotSupported(
      "indexes are not supported by this backend".to_string(),
    ))
  }

  async fn aggregate(&self, _collection: &str, _pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    Err(OrmError::NotSupported(
      "aggregation is not supported by this backend".to_string(),
    ))
  }

  // Administration and transactions are reachable through the bridge, but
  // they are not part of the Storage-shaped surface: each returns an
  // object-safe handle (None when the backend does not provide it). Keeping
  // them off the trait's method names avoids colliding with
  // `TransactionControl` and `AdminCommands` on concrete providers.
  fn transaction_backend(&self) -> Option<Arc<dyn TransactionBackend>> {
    None
  }

  fn admin_backend(&self) -> Option<Arc<dyn AdminBackend>> {
    None
  }

  // As `Storage::open_change_feed`: the bridge forwards the provider's native
  // change feed, so a watch through `Arc<dyn StorageBackend>` keeps the same
  // guarantee as one on the concrete provider.
  async fn open_change_feed(&self, _collection: &str) -> OrmResult<Option<ChangeFeed>> {
    Ok(None)
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
  }

  fn supports(&self, capability: Capability) -> bool {
    self.capabilities().supports(capability)
  }
}

#[async_trait]
impl<P> StorageBackend for P
where
  P: Storage + SchemaIntrospection + AdminCommands + TransactionControl + Send + Sync + 'static,
{
  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    Storage::find_many(self, collection, filter, skip, limit, sort_by, sort_asc).await
  }

  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    Storage::insert(self, collection, doc).await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    Storage::update(self, collection, id, doc).await
  }

  async fn update_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
    doc: Value,
  ) -> OrmResult<Value> {
    Storage::update_if_unchanged(self, collection, id, expected, doc).await
  }

  async fn delete_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
  ) -> OrmResult<bool> {
    Storage::delete_if_unchanged(self, collection, id, expected).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    Storage::delete(self, collection, id).await
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    Storage::count(self, collection, filter).await
  }

  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    SchemaIntrospection::list_collections(self).await
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    SchemaIntrospection::list_databases(self).await
  }

  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    AdminCommands::execute_raw(self, sql, params).await
  }

  async fn health(&self) -> OrmResult<ConnectionHealth> {
    AdminCommands::health_check_detailed(self).await
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    Storage::find_by_id(self, collection, id).await
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    Storage::patch(self, collection, id, patch).await
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    Storage::update_many(self, collection, filter, updates).await
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    Storage::delete_many(self, collection, filter).await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    Storage::create_index(self, collection, index).await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    Storage::drop_index(self, collection, index_name).await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Storage::list_indexes(self, collection).await
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    Storage::aggregate(self, collection, pipeline).await
  }

  fn transaction_backend(&self) -> Option<Arc<dyn TransactionBackend>> {
    Some(Arc::new(TransactionHandle(self.clone())))
  }

  async fn open_change_feed(&self, collection: &str) -> OrmResult<Option<ChangeFeed>> {
    Storage::open_change_feed(self, collection).await
  }

  fn admin_backend(&self) -> Option<Arc<dyn AdminBackend>> {
    Some(Arc::new(AdminHandle(self.clone())))
  }

  fn capabilities(&self) -> ProviderCapabilities {
    Storage::capabilities(self)
  }
}

// Bridges the dyn backend returned by connect_backend to the generic
// Repository<E, P> API. Operations outside the backend contract are honest
// NotSupported rather than an invented result.
#[async_trait]
impl Storage for Arc<dyn StorageBackend> {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    StorageBackend::insert(&**self, collection, doc).await
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    StorageBackend::find_by_id(&**self, collection, id).await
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
    StorageBackend::find_many(&**self, collection, filter, skip, limit, sort_by, sort_asc).await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    StorageBackend::update(&**self, collection, id, doc).await
  }

  async fn update_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
    doc: Value,
  ) -> OrmResult<Value> {
    StorageBackend::update_if_unchanged(&**self, collection, id, expected, doc).await
  }

  async fn delete_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
  ) -> OrmResult<bool> {
    StorageBackend::delete_if_unchanged(&**self, collection, id, expected).await
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    StorageBackend::patch(&**self, collection, id, patch).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    StorageBackend::delete(&**self, collection, id).await
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    StorageBackend::delete_many(&**self, collection, filter).await
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    StorageBackend::update_many(&**self, collection, filter, updates).await
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    StorageBackend::count(&**self, collection, filter).await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    StorageBackend::create_index(&**self, collection, index).await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    StorageBackend::drop_index(&**self, collection, index_name).await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    StorageBackend::list_indexes(&**self, collection).await
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    StorageBackend::aggregate(&**self, collection, pipeline).await
  }

  async fn health_check(&self) -> OrmResult<bool> {
    StorageBackend::health(&**self)
      .await
      .map(|health| health.healthy)
  }

  async fn open_change_feed(&self, collection: &str) -> OrmResult<Option<ChangeFeed>> {
    StorageBackend::open_change_feed(&**self, collection).await
  }

  fn capabilities(&self) -> ProviderCapabilities {
    StorageBackend::capabilities(&**self)
  }
}

// The bridge also carries the provider-side administration and transaction
// traits, forwarding through the backend's handles. Without these a provider
// reached through `connect_backend` advertised `Transactions` but could not
// begin one, and collection administration was unreachable.
#[async_trait]
impl SchemaIntrospection for Arc<dyn StorageBackend> {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    StorageBackend::list_collections(&**self).await
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.describe_collection(collection).await,
      None => Err(OrmError::NotSupported(
        "schema introspection is not supported by this backend".to_string(),
      )),
    }
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.collection_stats(collection).await,
      None => Err(OrmError::NotSupported(
        "schema introspection is not supported by this backend".to_string(),
      )),
    }
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    StorageBackend::list_indexes(&**self, collection).await
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.database_name().await,
      None => Err(OrmError::NotSupported(
        "schema introspection is not supported by this backend".to_string(),
      )),
    }
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    StorageBackend::list_databases(&**self).await
  }
}

#[async_trait]
impl AdminCommands for Arc<dyn StorageBackend> {
  async fn execute_raw(&self, sql: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    StorageBackend::execute_raw(&**self, sql, params).await
  }

  async fn create_collection(&self, name: &str, schema: Option<CollectionSchema>) -> OrmResult<()> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.create_collection(name, schema).await,
      None => Err(OrmError::NotSupported(
        "collection administration is not supported by this backend".to_string(),
      )),
    }
  }

  async fn drop_collection(&self, name: &str) -> OrmResult<()> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.drop_collection(name).await,
      None => Err(OrmError::NotSupported(
        "collection administration is not supported by this backend".to_string(),
      )),
    }
  }

  async fn rename_collection(&self, old_name: &str, new_name: &str) -> OrmResult<()> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.rename_collection(old_name, new_name).await,
      None => Err(OrmError::NotSupported(
        "collection administration is not supported by this backend".to_string(),
      )),
    }
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    match StorageBackend::admin_backend(&**self) {
      Some(admin) => admin.server_version().await,
      None => Ok(
        StorageBackend::health(&**self)
          .await?
          .server_version
          .unwrap_or_default(),
      ),
    }
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    StorageBackend::health(&**self).await
  }
}

#[async_trait]
impl TransactionControl for Arc<dyn StorageBackend> {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    match StorageBackend::transaction_backend(&**self) {
      Some(tx) => tx.begin().await,
      None => Err(OrmError::NotSupported(
        "transactions are not supported by this backend".to_string(),
      )),
    }
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    match StorageBackend::transaction_backend(&**self) {
      Some(tx) => tx.commit(id).await,
      None => Err(OrmError::NotSupported(
        "transactions are not supported by this backend".to_string(),
      )),
    }
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    match StorageBackend::transaction_backend(&**self) {
      Some(tx) => tx.rollback(id).await,
      None => Err(OrmError::NotSupported(
        "transactions are not supported by this backend".to_string(),
      )),
    }
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    match StorageBackend::transaction_backend(&**self) {
      Some(tx) => tx.is_active().await,
      None => Ok(false),
    }
  }
}
