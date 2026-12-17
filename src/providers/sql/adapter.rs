// Shared SQL dialect strategy and storage adapter.
//
// The three connection-owning SQL backends (SQLite, Postgres, MySQL) ask the
// same questions of their dialect and keep the same dialect-local state: a
// query builder and the id of at most one active transaction. That state and
// those questions live here, once, behind `SqlStorageAdapter<D>`; a backend
// supplies a zero-sized `D` and owns only its connection pool plus the
// backend-specific introspection/execution that a pool cannot share.
//
// This is the second half of the Phase 4 collapse: `executor.rs` already
// collapsed the document CRUD into one `Storage` body; this file collapses the
// dialect-local state and SQL shaping that sat beside it in three copies.

use crate::error::{OrmError, OrmResult};
use crate::provider::{ConnectionHealth, TransactionId};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::query::{Filter, OrderBy, Projection};
use crate::sql::introspection::TableIntrospector;
use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;
use std::marker::PhantomData;
use std::sync::Arc;

// The dialect-as-strategy half of the pair. Everything a backend asks its
// dialect is answered here; the enum in `crate::sql::types` stays the value
// type carried by query builders and query definitions.
pub trait SqlDialectStrategy: Send + Sync + 'static {
  fn dialect() -> SqlDialect;

  fn placeholder(index: usize) -> String {
    Self::dialect().parameter_placeholder(index)
  }

  fn quote_ident(name: &str) -> String {
    Self::dialect().quote_identifier(name)
  }

  fn returning_clause() -> &'static str {
    if matches!(Self::dialect(), SqlDialect::PostgreSQL) {
      " RETURNING *"
    } else {
      ""
    }
  }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SqliteDialect;

impl SqlDialectStrategy for SqliteDialect {
  fn dialect() -> SqlDialect {
    SqlDialect::SQLite
  }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PostgresDialect;

impl SqlDialectStrategy for PostgresDialect {
  fn dialect() -> SqlDialect {
    SqlDialect::PostgreSQL
  }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MySqlDialect;

impl SqlDialectStrategy for MySqlDialect {
  fn dialect() -> SqlDialect {
    SqlDialect::MySQL
  }
}

// The transaction state machine every connection-owning SQL backend needs:
// at most one active transaction id, with one reserve/validate/clear body and
// one set of messages. Drivers that do not use the full adapter still share
// this instead of re-implementing the checks.
#[derive(Clone, Default)]
pub struct TransactionState {
  inner: Arc<tokio::sync::Mutex<Option<TransactionId>>>,
}

impl TransactionState {
  pub fn new() -> Self {
    Self::default()
  }

  // Atomic check-and-reserve: concurrent begins cannot both win. The caller
  // supplies the already-active message so each backend keeps its wording.
  pub async fn reserve(&self, already_active: &str) -> OrmResult<TransactionId> {
    let mut state = self.inner.lock().await;
    if state.is_some() {
      return Err(OrmError::Transaction(already_active.to_string()));
    }
    let id = TransactionId::new(uuid::Uuid::new_v4().to_string());
    *state = Some(id.clone());
    Ok(id)
  }

  // One validation body for every commit and rollback.
  pub async fn validate(&self, id: &TransactionId) -> OrmResult<()> {
    match self.inner.lock().await.as_ref() {
      Some(active) if active == id => Ok(()),
      Some(_) => Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => Err(OrmError::Transaction("No active transaction".to_string())),
    }
  }

  pub async fn clear(&self) {
    *self.inner.lock().await = None;
  }

  pub async fn is_active(&self) -> bool {
    self.inner.lock().await.is_some()
  }
}

// Dialect-local state shared by every connection-owning SQL backend. The pool
// itself stays in the provider: rusqlite, deadpool-postgres and mysql_async
// pools have no common type, and `SqlExecutor` is the seam that runs SQL.
pub struct SqlStorageAdapter<D: SqlDialectStrategy> {
  query_builder: SqlQueryBuilder,
  transaction_state: TransactionState,
  _dialect: PhantomData<D>,
}

impl<D: SqlDialectStrategy> Clone for SqlStorageAdapter<D> {
  fn clone(&self) -> Self {
    Self {
      query_builder: self.query_builder.clone(),
      transaction_state: self.transaction_state.clone(),
      _dialect: PhantomData,
    }
  }
}

impl<D: SqlDialectStrategy> Default for SqlStorageAdapter<D> {
  fn default() -> Self {
    Self::new()
  }
}

impl<D: SqlDialectStrategy> SqlStorageAdapter<D> {
  pub fn new() -> Self {
    Self {
      query_builder: SqlQueryBuilder::new(D::dialect()),
      transaction_state: TransactionState::new(),
      _dialect: PhantomData,
    }
  }

  pub fn dialect(&self) -> SqlDialect {
    D::dialect()
  }

  pub fn query_builder(&self) -> &SqlQueryBuilder {
    &self.query_builder
  }

  // Exposed so a backend can share the state machine.
  pub fn transaction_state(&self) -> &TransactionState {
    &self.transaction_state
  }

  // Atomic check-and-reserve: concurrent begins cannot both win. The caller
  // supplies the already-active message so each backend keeps its wording.
  pub async fn reserve_transaction(&self, already_active: &str) -> OrmResult<TransactionId> {
    self.transaction_state.reserve(already_active).await
  }

  // One validation body for every commit and rollback. The messages are the
  // ones the three backends already returned.
  pub async fn validate_transaction(&self, id: &TransactionId) -> OrmResult<()> {
    self.transaction_state.validate(id).await
  }

  pub async fn clear_transaction(&self) {
    self.transaction_state.clear().await;
  }

  pub async fn is_transaction_active(&self) -> bool {
    self.transaction_state.is_active().await
  }
}

impl<D: SqlDialectStrategy> SqlProviderHelpers for SqlStorageAdapter<D> {
  fn dialect(&self) -> SqlDialect {
    D::dialect()
  }

  fn query_builder(&self) -> &SqlQueryBuilder {
    &self.query_builder
  }

  // Route the three dialect-specific answers through the strategy so there
  // is exactly one place that decides a placeholder, an identifier quote or a
  // RETURNING clause for a given backend.
  fn quote_identifier(&self, name: &str) -> String {
    D::quote_ident(name)
  }

  fn placeholder(&self, index: usize) -> String {
    D::placeholder(index)
  }

  fn returning_clause(&self) -> &'static str {
    D::returning_clause()
  }
}

// The `build_select` wrapper used to be three identical bodies in the three
// providers. It needs the provider (a `TableIntrospector`) and its builder;
// both are available through these two bounds.
#[allow(clippy::too_many_arguments)]
pub async fn build_select_for<I>(
  introspector: &I,
  table: &str,
  filter: Option<&Filter>,
  projection: Option<&Projection>,
  order_by: Option<&[OrderBy]>,
  limit: Option<u32>,
  offset: Option<u64>,
) -> OrmResult<String>
where
  I: TableIntrospector + SqlProviderHelpers,
{
  crate::sql::introspection::build_select(
    introspector,
    introspector.query_builder(),
    table,
    filter,
    projection,
    order_by,
    limit,
    offset,
  )
  .await
}

// The `ConnectionHealth` assembly was byte-identical in all three providers.
// The two inputs stay with the backend: MySQL's inherent `health_check`
// actually pings the pool while the other two use the `Storage` default, and
// a generic helper would silently pick the latter for MySQL.
pub fn health_check_details(healthy: bool, server_version: String) -> ConnectionHealth {
  ConnectionHealth {
    healthy,
    latency_ms: None,
    server_version: Some(server_version),
    connected_at: None,
    pool_stats: None,
  }
}

#[cfg(test)]
mod tests;
