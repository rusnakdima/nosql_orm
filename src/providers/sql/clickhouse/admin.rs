use super::provider::ClickHouseProvider;
// ClickHouse provider on the official `clickhouse` HTTP crate.
//
// ClickHouse speaks SQL over HTTP without prepared statements, so the crate
// binds `?` placeholders client-side and every statement here goes through
// `Query::bind`. Rows come back as one `JSON` document (meta + data), which
// is parsed into the JSON objects the shared `Storage` body expects.
//
// ClickHouse is not a row store with transactions: UPDATE is a mutation,
// indexes are skip indexes, and there is no interactive transaction. The
// translations below say so in code instead of pretending otherwise.

use crate::error::{OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionSchema, ConnectionHealth, RawResult, TransactionControl, TransactionId,
};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::providers::sql::utils::{statement_kind, StatementKind};
use crate::providers::sql::SqlExecutor;
use async_trait::async_trait;
use serde_json::Value;

#[async_trait]
impl AdminCommands for ClickHouseProvider {
  async fn execute_raw(&self, query: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    if statement_kind(query) == StatementKind::Write {
      let affected_rows = self.execute(query, params).await?;
      return Ok(RawResult {
        columns: vec![],
        rows: vec![],
        affected_rows,
        last_insert_id: None,
      });
    }

    let (names, rows) = self.query_rows(query, params).await?;
    let rows_data: Vec<Vec<Value>> = rows
      .iter()
      .map(|row| {
        if names.is_empty() {
          return row
            .as_object()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        }
        names
          .iter()
          .map(|name| row.get(name).cloned().unwrap_or(Value::Null))
          .collect()
      })
      .collect();

    Ok(RawResult {
      affected_rows: rows_data.len() as u64,
      columns: names,
      rows: rows_data,
      last_insert_id: None,
    })
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    let sql = self.build_create_table_sql(collection);
    self.execute(&sql, Vec::new()).await?;
    Ok(())
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    let sql = self.build_drop_table_sql(collection);
    self.execute(&sql, Vec::new()).await?;
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    let sql = self.build_rename_table_sql(from, to);
    self.execute(&sql, Vec::new()).await?;
    Ok(())
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    let (_names, rows) = self.query_rows("SELECT version()", Vec::new()).await?;
    Ok(
      rows
        .first()
        .and_then(|row| {
          row
            .get("version")
            .or_else(|| row.as_object().and_then(|map| map.values().next()))
        })
        .and_then(Value::as_str)
        .unwrap_or("clickhouse")
        .to_string(),
    )
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    let server_version = self.get_server_version().await?;
    Ok(ConnectionHealth {
      healthy: true,
      latency_ms: None,
      server_version: Some(server_version),
      connected_at: None,
      pool_stats: None,
    })
  }
}

// ClickHouse has no interactive transactions: mutations commit on their own.
// The trait is implemented so the provider satisfies the same contract as
// every other backend, and it reports that honestly instead of faking state.
#[async_trait]
impl TransactionControl for ClickHouseProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    Err(OrmError::NotSupported(
      "ClickHouse has no interactive transactions; mutations commit on their own".to_string(),
    ))
  }

  async fn commit_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "ClickHouse has no interactive transactions; mutations commit on their own".to_string(),
    ))
  }

  async fn rollback_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "ClickHouse has no interactive transactions; mutations commit on their own".to_string(),
    ))
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(false)
  }
}
