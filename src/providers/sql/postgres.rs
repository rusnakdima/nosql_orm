use crate::error::{map_err_connection, map_err_query, OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, FieldInfo,
  IndexInfo, ProviderConfig, RawResult, SavepointControl, SchemaIntrospection, Storage,
  TransactionControl, TransactionId,
};
use crate::providers::sql::adapter::{
  build_select_for, health_check_details, PostgresDialect, SqlStorageAdapter,
};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::providers::sql::row;
use crate::providers::sql::utils::{statement_kind, StatementKind};
use crate::query::{Filter, OrderBy, Projection};
use crate::sql::introspection::TableIntrospector;
use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;
use async_trait::async_trait;
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone)]
pub struct PostgresProvider {
  pool: Pool,
  // Dialect, query builder and transaction state come from the shared
  // adapter; this provider owns the pool and the per-transaction client.
  adapter: SqlStorageAdapter<PostgresDialect>,
  tx_connection: std::sync::Arc<tokio::sync::Mutex<Option<deadpool_postgres::Object>>>,
}

impl PostgresProvider {
  pub async fn connect(uri: impl AsRef<str>) -> OrmResult<Self> {
    let uri_str = uri.as_ref();

    let pg_config: tokio_postgres::Config = uri_str
      .parse()
      .map_err(|e| OrmError::Connection(format!("Invalid PostgreSQL connection string: {}", e)))?;

    let mgr_config = ManagerConfig {
      recycling_method: RecyclingMethod::Fast,
    };
    let mgr = Manager::from_config(pg_config, tokio_postgres::NoTls, mgr_config);
    let pool = Pool::builder(mgr)
      .max_size(16)
      .build()
      .map_err(|e| OrmError::Connection(format!("Failed to create pool: {}", e)))?;

    Ok(Self {
      pool,
      adapter: SqlStorageAdapter::new(),
      tx_connection: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
    })
  }

  pub async fn from_config(config: &ProviderConfig) -> OrmResult<Self> {
    Self::connect(&config.connection).await
  }

  pub fn dialect(&self) -> SqlDialect {
    self.adapter.dialect()
  }

  pub fn query_builder(&self) -> &SqlQueryBuilder {
    self.adapter.query_builder()
  }

  pub async fn build_select(
    &self,
    table: &str,
    filter: Option<&Filter>,
    projection: Option<&Projection>,
    order_by: Option<&[OrderBy]>,
    limit: Option<u32>,
    offset: Option<u64>,
  ) -> OrmResult<String> {
    build_select_for(self, table, filter, projection, order_by, limit, offset).await
  }
}

impl SqlProviderHelpers for PostgresProvider {
  fn dialect(&self) -> SqlDialect {
    self.adapter.dialect()
  }

  fn query_builder(&self) -> &SqlQueryBuilder {
    self.adapter.query_builder()
  }

  fn quote_identifier(&self, name: &str) -> String {
    self.adapter.quote_identifier(name)
  }

  fn placeholder(&self, index: usize) -> String {
    self.adapter.placeholder(index)
  }

  fn returning_clause(&self) -> &'static str {
    self.adapter.returning_clause()
  }
}

#[async_trait]
impl TableIntrospector for PostgresProvider {
  async fn table_columns(&self, table: &str) -> OrmResult<Vec<String>> {
    let sql = "SELECT a.attname::text
               FROM pg_catalog.pg_attribute a
               JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
               WHERE n.nspname = current_schema()
                 AND c.relname = $1
                 AND a.attnum > 0
                 AND NOT a.attisdropped
               ORDER BY a.attnum";

    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[&table]).await)?;

    let mut columns = Vec::with_capacity(rows.len());
    for row in rows {
      let name: String = row.get(0);
      columns.push(name);
    }
    Ok(columns)
  }
}

fn extract_index_fields(indexdef: &str) -> Vec<(String, i32)> {
  // Both `expect`s are unreachable by construction: the pattern is a static
  // literal (it compiles, and `indexdef` only ever comes from pg_indexes),
  // and group 1 is mandatory in it, so every capture carries group 1.
  let fields_re = regex::Regex::new(r"\((\w+)(?:\s+ASC|\s+DESC)?\)")
    .expect("static index pattern is a valid regex"); // ignore-unwrap: compile-time-constant pattern
  fields_re
    .captures_iter(indexdef)
    .map(|c| {
      let field = c
        .get(1)
        .expect("group 1 is mandatory in the static index pattern"); // ignore-unwrap: the pattern has exactly one capture group
      (field.as_str().to_string(), 1i32)
    })
    .collect()
}

fn determine_index_type(indexdef: &str) -> String {
  if indexdef.contains(" USING gin") {
    "gin".to_string()
  } else if indexdef.contains(" USING gist") {
    "gist".to_string()
  } else if indexdef.contains(" USING hash") {
    "hash".to_string()
  } else {
    "b-tree".to_string()
  }
}

#[async_trait]
impl crate::providers::sql::SqlExecutor for PostgresProvider {
  async fn execute(&self, sql: &str, params: Vec<Value>) -> OrmResult<u64> {
    let guard = self.tx_connection.lock().await;
    let pooled;
    let client = if let Some(tx) = guard.as_ref() {
      tx
    } else {
      drop(guard);
      pooled = map_err_connection(self.pool.get().await)?;
      &pooled
    };
    let statement = map_err_query(client.prepare_cached(sql).await)?;
    let owned = bind_params(&statement, &params)?;
    let refs = param_refs(&owned);
    map_err_query(client.execute(&statement, &refs).await)
  }

  async fn query(&self, sql: &str, params: Vec<Value>) -> OrmResult<Vec<Value>> {
    let guard = self.tx_connection.lock().await;
    let pooled;
    let client = if let Some(tx) = guard.as_ref() {
      tx
    } else {
      drop(guard);
      pooled = map_err_connection(self.pool.get().await)?;
      &pooled
    };
    let statement = map_err_query(client.prepare_cached(sql).await)?;
    let owned = bind_params(&statement, &params)?;
    let refs = param_refs(&owned);
    let rows = map_err_query(client.query(&statement, &refs).await)?;
    Ok(rows.iter().map(row::row_to_json_postgres).collect())
  }

  async fn list_indexes_for(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let sql = "
            SELECT indexname, indexdef
            FROM pg_indexes
            WHERE schemaname = 'public' AND tablename = $1
        ";

    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[&collection]).await)?;

    let indexes = rows
      .iter()
      .map(|row| {
        let name: String = row.get("indexname");
        let indexdef: String = row.get("indexdef");
        let unique = indexdef.contains("UNIQUE");
        let fields = extract_index_fields(&indexdef);

        IndexInfo {
          name,
          collection: collection.to_string(),
          fields: fields.into_iter().map(|(f, _)| f).collect(),
          index_type: determine_index_type(&indexdef),
          unique,
          sparse: false,
        }
      })
      .collect();

    Ok(indexes)
  }
}

#[async_trait]
impl SchemaIntrospection for PostgresProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let sql = "
            SELECT table_name
            FROM information_schema.tables
            WHERE table_schema = 'public'
        ";

    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[]).await)?;

    let mut collections = Vec::new();
    for row in rows {
      let name: String = row.get("table_name");
      let count_sql = format!(
        "SELECT COUNT(*) FROM {}",
        self.adapter.quote_identifier(&name)
      );
      let count_row = map_err_query(client.query_one(&count_sql, &[]).await)?;
      let count: i64 = count_row.get(0);
      collections.push(CollectionMeta {
        name,
        document_count: count as u64,
        size_bytes: 0,
        created_at: None,
        updated_at: None,
      });
    }
    Ok(collections)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let sql = "
            SELECT column_name, data_type
            FROM information_schema.columns
            WHERE table_schema = 'public' AND table_name = $1
        ";

    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[&collection]).await)?;

    let mut fields = HashMap::new();
    for row in rows {
      let name: String = row.get("column_name");
      let data_type: String = row.get("data_type");
      fields.insert(
        name.clone(),
        FieldInfo {
          name,
          field_type: data_type,
          nullable: true,
          default_value: None,
        },
      );
    }
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields,
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    let count_sql = format!(
      "SELECT COUNT(*) FROM {}",
      self.adapter.quote_identifier(collection)
    );
    let size_sql = format!(
      "SELECT pg_total_relation_size('{}')",
      self.adapter.quote_identifier(collection)
    );

    let client = map_err_connection(self.pool.get().await)?;
    let count_row = map_err_query(client.query_one(&count_sql, &[]).await)?;
    let count: i64 = count_row.get(0);

    let size_row = map_err_query(client.query_one(&size_sql, &[]).await)?;
    let size: i64 = size_row.get(0);

    Ok(CollectionStats {
      name: collection.to_string(),
      document_count: count as u64,
      size_bytes: size as u64,
      storage_size_bytes: size as u64,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: if count > 0 { size / count } else { 0 } as u64,
    })
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let sql = "
            SELECT indexname, indexdef
            FROM pg_indexes
            WHERE schemaname = 'public' AND tablename = $1
        ";

    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[&collection]).await)?;

    let indexes = rows
      .iter()
      .map(|row| {
        let name: String = row.get("indexname");
        let indexdef: String = row.get("indexdef");
        let unique = indexdef.contains("UNIQUE");
        let fields = extract_index_fields(&indexdef);

        IndexInfo {
          name,
          collection: collection.to_string(),
          fields: fields.into_iter().map(|(f, _)| f).collect(),
          index_type: determine_index_type(&indexdef),
          unique,
          sparse: false,
        }
      })
      .collect();
    Ok(indexes)
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    let sql = "SELECT current_database()";
    let client = map_err_connection(self.pool.get().await)?;
    let row = map_err_query(client.query_one(sql, &[]).await)?;
    let name: String = row.get(0);
    Ok(name)
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    let sql = "SELECT datname FROM pg_database WHERE datistemplate = false";
    let client = map_err_connection(self.pool.get().await)?;
    let rows = map_err_query(client.query(sql, &[]).await)?;
    let names: Vec<String> = rows.iter().map(|row| row.get("datname")).collect();
    Ok(names)
  }
}

type PgParam = Box<dyn tokio_postgres::types::ToSql + Sync + Send>;

fn param_refs(params: &[PgParam]) -> Vec<&(dyn tokio_postgres::types::ToSql + Sync)> {
  params.iter().map(|p| p.as_ref() as _).collect()
}

fn bind_params(statement: &tokio_postgres::Statement, params: &[Value]) -> OrmResult<Vec<PgParam>> {
  if statement.params().len() != params.len() {
    return Err(OrmError::Query(
      "PostgreSQL parameter count mismatch".into(),
    ));
  }
  params
    .iter()
    .zip(statement.params())
    .map(|(value, ty)| typed_param(value, ty))
    .collect()
}

// A JSON integer has no width and record identifiers can arrive as text.
// Bind against the server's declared type, rejecting overflow before execution.
fn typed_param(value: &Value, ty: &tokio_postgres::types::Type) -> OrmResult<PgParam> {
  use tokio_postgres::types::Type;
  fn integer<T: std::str::FromStr>(value: &Value) -> OrmResult<Option<T>> {
    if value.is_null() {
      return Ok(None);
    }
    let text = value
      .as_str()
      .map(str::to_owned)
      .unwrap_or_else(|| value.to_string());
    text
      .parse()
      .map(Some)
      .map_err(|_| OrmError::Query("Invalid or out-of-range PostgreSQL integer".into()))
  }
  Ok(match *ty {
    Type::INT2 => Box::new(integer::<i16>(value)?),
    Type::INT4 => Box::new(integer::<i32>(value)?),
    Type::INT8 => Box::new(integer::<i64>(value)?),
    _ => to_postgres_param(value),
  })
}

fn to_postgres_param(value: &Value) -> Box<dyn tokio_postgres::types::ToSql + Sync + Send> {
  match value {
    // NULL must bind as NULL; an empty string is a value, not the absence of one.
    Value::Null => {
      Box::new(Option::<String>::None) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>
    }
    Value::Bool(b) => Box::new(*b) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>,
    Value::Number(n) => {
      if let Some(i) = n.as_i64() {
        Box::new(i) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>
      } else if let Some(f) = n.as_f64() {
        Box::new(f) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>
      } else {
        Box::new(n.to_string()) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>
      }
    }
    Value::String(s) => Box::new(s.clone()) as Box<dyn tokio_postgres::types::ToSql + Sync + Send>,
    Value::Array(arr) => Box::new(serde_json::to_string(arr).unwrap_or_default())
      as Box<dyn tokio_postgres::types::ToSql + Sync + Send>,
    Value::Object(obj) => Box::new(serde_json::to_string(obj).unwrap_or_default())
      as Box<dyn tokio_postgres::types::ToSql + Sync + Send>,
  }
}

// Raw execution against one connection, shared by the pool and the active
// transaction connection so raw SQL inside a transaction joins it.
async fn execute_raw_on_postgres(
  client: &tokio_postgres::Client,
  query: &str,
  params: &[Value],
) -> OrmResult<RawResult> {
  let statement = map_err_query(client.prepare(query).await)?;
  let owned = bind_params(&statement, params)?;
  let param_refs = param_refs(&owned);
  if statement_kind(query) == StatementKind::Write {
    let affected_rows = map_err_query(client.execute(&statement, &param_refs).await)?;
    return Ok(RawResult {
      columns: vec![],
      rows: vec![],
      affected_rows,
      last_insert_id: None,
    });
  }

  let rows = map_err_query(client.query(&statement, &param_refs).await)?;

  let columns: Vec<String> = rows
    .first()
    .map(|row| row.columns().iter().map(|c| c.name().to_string()).collect())
    .unwrap_or_default();

  let rows_data: Vec<Vec<Value>> = rows
    .iter()
    .map(|row| {
      let json = row::row_to_json_postgres(row);
      columns
        .iter()
        .map(|name| json.get(name).cloned().unwrap_or(Value::Null))
        .collect()
    })
    .collect();

  Ok(RawResult {
    affected_rows: rows_data.len() as u64,
    columns,
    rows: rows_data,
    last_insert_id: None,
  })
}

#[async_trait]
impl AdminCommands for PostgresProvider {
  async fn execute_raw(&self, query: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    // Inside a transaction the raw statement must run on the transaction's
    // connection, or a rollback would silently keep its effects.
    let tx_guard = self.tx_connection.lock().await;
    if let Some(client) = tx_guard.as_ref() {
      return execute_raw_on_postgres(client, query, &params).await;
    }
    drop(tx_guard);
    let client = map_err_connection(self.pool.get().await)?;
    execute_raw_on_postgres(&client, query, &params).await
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    let sql = self.build_create_table_sql(collection);
    let client = map_err_connection(self.pool.get().await)?;
    map_err_query(client.execute(&sql, &[]).await)?;
    Ok(())
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    let sql = self.build_drop_table_sql(collection);
    let client = map_err_connection(self.pool.get().await)?;
    map_err_query(client.execute(&sql, &[]).await)?;
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    let sql = self.build_rename_table_sql(from, to);
    let client = map_err_connection(self.pool.get().await)?;
    map_err_query(client.execute(&sql, &[]).await)?;
    Ok(())
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    let sql = "SELECT version()";
    let client = map_err_connection(self.pool.get().await)?;
    let row = map_err_query(client.query_one(sql, &[]).await)?;
    let version: String = row.get(0);
    Ok(version)
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    let healthy = self.health_check().await?;
    let server_version = self.get_server_version().await?;
    Ok(health_check_details(healthy, server_version))
  }
}

#[async_trait]
impl TransactionControl for PostgresProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    let id = self
      .adapter
      .reserve_transaction("A transaction is already active")
      .await?;

    // Acquire a dedicated connection and run BEGIN on it. If either step
    // fails the reserved state must be released again.
    let begun = async {
      let client = map_err_connection(self.pool.get().await)?;
      client
        .execute("BEGIN", &[])
        .await
        .map_err(|e| OrmError::Transaction(format!("Failed to begin transaction: {}", e)))?;
      Ok::<_, OrmError>(client)
    }
    .await;

    match begun {
      Ok(client) => {
        *self.tx_connection.lock().await = Some(client);
        Ok(id)
      }
      Err(err) => {
        self.adapter.clear_transaction().await;
        Err(err)
      }
    }
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    self.adapter.validate_transaction(&id).await?;

    // Execute COMMIT on the dedicated connection
    let mut tx_conn = self.tx_connection.lock().await;
    if let Some(client) = tx_conn.as_mut() {
      client
        .execute("COMMIT", &[])
        .await
        .map_err(|e| OrmError::Transaction(format!("Failed to commit: {}", e)))?;
    }
    *tx_conn = None;
    self.adapter.clear_transaction().await;
    Ok(())
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    self.adapter.validate_transaction(&id).await?;

    let mut tx_conn = self.tx_connection.lock().await;
    if let Some(client) = tx_conn.as_mut() {
      client
        .execute("ROLLBACK", &[])
        .await
        .map_err(|e| OrmError::Transaction(format!("Failed to rollback: {}", e)))?;
    }
    *tx_conn = None;
    self.adapter.clear_transaction().await;
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.adapter.is_transaction_active().await)
  }
}

// Savepoints run on the dedicated transaction connection: the same pooled
// client that executed BEGIN.
#[async_trait]
impl SavepointControl for PostgresProvider {
  async fn savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    let mut tx_conn = self.tx_connection.lock().await;
    let client = tx_conn
      .as_mut()
      .ok_or_else(|| OrmError::Transaction("no active transaction".to_string()))?;
    let sql = format!("SAVEPOINT {}", name);
    client
      .execute(&sql, &[])
      .await
      .map_err(|e| OrmError::Transaction(format!("savepoint {} failed: {}", name, e)))?;
    Ok(())
  }

  async fn release_savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    let mut tx_conn = self.tx_connection.lock().await;
    let client = tx_conn
      .as_mut()
      .ok_or_else(|| OrmError::Transaction("no active transaction".to_string()))?;
    let sql = format!("RELEASE SAVEPOINT {}", name);
    client
      .execute(&sql, &[])
      .await
      .map_err(|e| OrmError::Transaction(format!("release of savepoint {} failed: {}", name, e)))?;
    Ok(())
  }

  async fn rollback_to_savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    let mut tx_conn = self.tx_connection.lock().await;
    let client = tx_conn
      .as_mut()
      .ok_or_else(|| OrmError::Transaction("no active transaction".to_string()))?;
    let sql = format!("ROLLBACK TO SAVEPOINT {}", name);
    client.execute(&sql, &[]).await.map_err(|e| {
      OrmError::Transaction(format!("rollback to savepoint {} failed: {}", name, e))
    })?;
    Ok(())
  }
}

#[cfg(test)]
mod binding_tests {
  use super::*;
  use tokio_postgres::types::Type;

  #[test]
  fn integer_parameters_respect_width_and_accept_text_ids_and_nulls() {
    for kind in [Type::INT2, Type::INT4, Type::INT8] {
      for value in [Value::from(72), Value::from("72"), Value::Null] {
        let param = typed_param(&value, &kind).unwrap();
        assert!(param.to_sql_checked(&kind, &mut Default::default()).is_ok());
      }
    }
    assert!(typed_param(&Value::from(32768), &Type::INT2).is_err());
    assert!(typed_param(&Value::from("2147483648"), &Type::INT4).is_err());
    assert!(typed_param(&Value::from(1.2), &Type::INT8).is_err());
  }
}
