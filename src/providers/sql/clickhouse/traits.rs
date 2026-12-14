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

use crate::error::OrmResult;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::sql::introspection::TableIntrospector;
use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;
use async_trait::async_trait;
use serde_json::Value;

impl SqlProviderHelpers for ClickHouseProvider {
  fn dialect(&self) -> SqlDialect {
    self.dialect
  }

  fn query_builder(&self) -> &SqlQueryBuilder {
    &self.query_builder
  }
}

#[async_trait]
impl TableIntrospector for ClickHouseProvider {
  async fn table_columns(&self, table: &str) -> OrmResult<Vec<String>> {
    let sql = "SELECT name FROM system.columns WHERE database = currentDatabase() AND table = ? ORDER BY position";
    let (_names, rows) = self
      .query_rows(sql, vec![Value::String(table.to_string())])
      .await?;
    Ok(
      rows
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect(),
    )
  }
}

#[async_trait]
impl crate::providers::sql::SqlExecutor for ClickHouseProvider {
  async fn execute(&self, sql: &str, params: Vec<Value>) -> OrmResult<u64> {
    self.write(sql, params).await
  }

  async fn query(&self, sql: &str, params: Vec<Value>) -> OrmResult<Vec<Value>> {
    let (_names, rows) = self.query_rows(sql, params).await?;
    Ok(rows)
  }

  async fn list_indexes_for(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let sql = "SELECT * FROM system.indices WHERE database = currentDatabase() AND table = ?";
    let (_names, rows) = self
      .query_rows(sql, vec![Value::String(collection.to_string())])
      .await?;

    let indexes = rows
      .iter()
      .filter_map(|row| {
        let name = row.get("name")?.as_str()?.to_string();
        let index_type = row
          .get("type")
          .and_then(Value::as_str)
          .unwrap_or("minmax")
          .to_string();
        let expr = row
          .get("expr")
          .and_then(Value::as_str)
          .unwrap_or_default()
          .trim_matches(|c| c == '(' || c == ')')
          .to_string();
        let fields = expr
          .split(',')
          .map(str::trim)
          .filter(|field| !field.is_empty())
          .map(str::to_string)
          .collect();
        let unique = row
          .get("is_unique")
          .and_then(Value::as_bool)
          .unwrap_or(false);
        Some(IndexInfo {
          name,
          collection: collection.to_string(),
          fields,
          index_type,
          unique,
          sparse: true,
        })
      })
      .collect();

    Ok(indexes)
  }

  fn sql_capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
      .with(Capability::Indexes)
      .with(Capability::RawQueries)
  }
}
