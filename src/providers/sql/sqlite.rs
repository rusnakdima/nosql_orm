use crate::error::{OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, FieldInfo,
  IndexInfo, ProviderConfig, RawResult, SavepointControl, SchemaIntrospection, Storage,
  TransactionControl, TransactionId,
};
use crate::providers::sql::adapter::{
  build_select_for, health_check_details, SqlStorageAdapter, SqliteDialect,
};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::providers::sql::row;
use crate::query::{Filter, OrderBy, Projection};
use crate::sql::introspection::TableIntrospector;
use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct SqliteProvider {
  conn: Arc<tokio::sync::Mutex<rusqlite::Connection>>,
  // Dialect, query builder and transaction state are not SQLite-specific:
  // they live in the shared adapter; this provider owns only the connection.
  adapter: SqlStorageAdapter<SqliteDialect>,
}

impl SqliteProvider {
  pub async fn connect(path: impl AsRef<str>) -> OrmResult<Self> {
    Self::open(path.as_ref(), false).await
  }

  pub(crate) async fn open(path: &str, probe: bool) -> OrmResult<Self> {
    Self::open_with(
      path,
      probe.then_some(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY),
    )
    .await
  }

  pub(crate) async fn open_existing(path: &str) -> OrmResult<Self> {
    Self::open_with(path, Some(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)).await
  }

  async fn open_with(path: &str, existing: Option<rusqlite::OpenFlags>) -> OrmResult<Self> {
    let path_str = path.to_owned();
    let conn = tokio::task::spawn_blocking(move || {
      if let Some(flags) = existing.filter(|_| path_str != ":memory:") {
        if !Path::new(&path_str).is_file() {
          return Err(OrmError::Connection(
            "Choose an existing SQLite file.".into(),
          ));
        }
        // A metadata check alone races removal. Never pass CREATE to SQLite.
        let conn = rusqlite::Connection::open_with_flags(&path_str, flags)
          .map_err(|_| OrmError::Connection("Cannot read the selected SQLite file.".into()))?;
        // Opening a handle or selecting a constant does not validate the header.
        conn
          .query_row("PRAGMA schema_version", [], |_| Ok(()))
          .map_err(|_| OrmError::Connection("Cannot read the SQLite schema.".into()))?;
        return Ok(conn);
      }
      if path_str != ":memory:" {
        let db_path = Path::new(&path_str);
        if let Some(parent) = db_path.parent() {
          if !parent.exists() {
            std::fs::create_dir_all(parent)
              .map_err(|e| OrmError::Connection(format!("Failed to create directory: {}", e)))?;
          }
        }
      }

      rusqlite::Connection::open(&path_str)
        .map_err(|e| OrmError::Connection(format!("Failed to open SQLite: {}", e)))
    })
    .await
    .map_err(|e| OrmError::Connection(format!("Task join error: {}", e)))??;

    conn
      .execute_batch("PRAGMA foreign_keys = ON;")
      .map_err(|e| OrmError::Connection(format!("Failed to set pragma: {}", e)))?;

    Ok(Self {
      conn: Arc::new(tokio::sync::Mutex::new(conn)),
      adapter: SqlStorageAdapter::new(),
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

  async fn with_connection<R, F>(&self, f: F) -> OrmResult<R>
  where
    F: FnOnce(&rusqlite::Connection) -> Result<R, rusqlite::Error> + Send + 'static,
    R: Send + 'static,
  {
    let conn = self.conn.clone();
    let result = tokio::task::spawn_blocking(move || {
      let guard = conn.blocking_lock();
      f(&guard)
    })
    .await
    .map_err(|e| OrmError::Connection(format!("Task join error: {}", e)))?;
    // A rejected statement leaves the connection usable. Keep file failures
    // distinct so callers do not advise reconnecting for a missing table.
    result.map_err(|error| {
      use rusqlite::ErrorCode;
      match error.sqlite_error_code() {
        Some(
          ErrorCode::CannotOpen
          | ErrorCode::SystemIoFailure
          | ErrorCode::NotADatabase
          | ErrorCode::DatabaseCorrupt,
        ) => OrmError::Connection(format!("SQLite error: {error}")),
        _ => OrmError::query(error),
      }
    })
  }

  async fn list_sqlite_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let dialect = self.adapter.dialect();
    let table = collection.to_string();
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(&format!(
          "PRAGMA index_list({})",
          dialect.quote_identifier(&table)
        ))?;
        let mut rows = stmt.query([])?;
        let mut names: Vec<(String, bool)> = Vec::new();
        while let Some(row) = rows.next()? {
          let name: String = row.get(1)?;
          let unique: i64 = row.get(2)?;
          // sqlite_autoindex_* backs a PRIMARY KEY or UNIQUE constraint: no
          // CREATE INDEX statement created it and DROP INDEX cannot remove it.
          if name.starts_with("sqlite_autoindex_") {
            continue;
          }
          names.push((name, unique != 0));
        }

        let mut indexes = Vec::new();
        for (name, unique) in names {
          let mut info_stmt = conn_guard.prepare(&format!(
            "PRAGMA index_info({})",
            dialect.quote_identifier(&name)
          ))?;
          let mut info_rows = info_stmt.query([])?;
          let mut fields = Vec::new();
          while let Some(info) = info_rows.next()? {
            let field: String = info.get(2)?;
            fields.push(field);
          }
          indexes.push(IndexInfo {
            name,
            collection: table.clone(),
            fields,
            index_type: "btree".to_string(),
            unique,
            sparse: false,
          });
        }
        Ok(indexes)
      })
      .await
  }
}

fn to_sqlite_param(value: &Value) -> rusqlite::types::Value {
  match value {
    Value::Null => rusqlite::types::Value::Null,
    Value::Bool(b) => rusqlite::types::Value::Integer(i64::from(*b)),
    Value::Number(n) => {
      if let Some(i) = n.as_i64() {
        rusqlite::types::Value::Integer(i)
      } else if let Some(f) = n.as_f64() {
        rusqlite::types::Value::Real(f)
      } else {
        rusqlite::types::Value::Text(n.to_string())
      }
    }
    Value::String(s) => rusqlite::types::Value::Text(s.clone()),
    Value::Array(_) | Value::Object(_) => {
      rusqlite::types::Value::Text(serde_json::to_string(value).unwrap_or_default())
    }
  }
}

impl SqlProviderHelpers for SqliteProvider {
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
impl TableIntrospector for SqliteProvider {
  async fn table_columns(&self, table: &str) -> OrmResult<Vec<String>> {
    let dialect = self.adapter.dialect();
    let table = table.to_string();
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(&format!(
          "PRAGMA table_info({})",
          dialect.quote_identifier(&table)
        ))?;
        let mut rows = stmt.query([])?;
        let mut columns = Vec::new();
        while let Some(row) = rows.next()? {
          let name: String = row.get(1)?;
          columns.push(name);
        }
        Ok(columns)
      })
      .await
  }
}

#[async_trait]
impl crate::providers::sql::SqlExecutor for SqliteProvider {
  async fn generates_row_id(&self, collection: &str) -> OrmResult<bool> {
    // A true INTEGER PRIMARY KEY aliases rowid. Composite, DESC and
    // WITHOUT ROWID keys have a separate primary index and cannot use NULL.
    let table = collection.to_owned();
    self
      .with_connection(move |conn| {
        conn.query_row(
          "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1)
           WHERE lower(name) = 'id' AND upper(type) = 'INTEGER' AND pk = 1)
           AND NOT EXISTS (SELECT 1 FROM pragma_index_list(?1) WHERE origin = 'pk')",
          [table],
          |row| row.get(0),
        )
      })
      .await
  }

  async fn execute(&self, sql: &str, params: Vec<Value>) -> OrmResult<u64> {
    let sql = sql.to_string();
    self
      .with_connection(move |conn_guard| {
        let rows = conn_guard.execute(
          &sql,
          rusqlite::params_from_iter(params.iter().map(to_sqlite_param)),
        )?;
        Ok(rows as u64)
      })
      .await
  }

  async fn query(&self, sql: &str, params: Vec<Value>) -> OrmResult<Vec<Value>> {
    let sql = sql.to_string();
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(&sql)?;
        let mut results = Vec::new();
        let mut rows = stmt.query(rusqlite::params_from_iter(
          params.iter().map(to_sqlite_param),
        ))?;
        while let Some(row) = rows.next()? {
          if let Ok(value) = row::row_to_json_sqlite(row) {
            results.push(value);
          }
        }
        Ok(results)
      })
      .await
  }

  async fn list_indexes_for(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.list_sqlite_indexes(collection).await
  }
}

#[async_trait]
impl SchemaIntrospection for SqliteProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(
          "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let mut rows = stmt.query([])?;
        let mut collections = Vec::new();
        while let Some(row) = rows.next()? {
          let name: String = row.get(0)?;
          let count: i64 =
            conn_guard.query_row(&format!("SELECT COUNT(*) FROM {}", name), [], |r| r.get(0))?;
          collections.push(CollectionMeta {
            name,
            document_count: count as u64,
            size_bytes: 0,
            created_at: None,
            updated_at: None,
          });
        }
        Ok(collections)
      })
      .await
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let dialect = self.adapter.dialect();
    let collection = collection.to_string();
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(&format!(
          "PRAGMA table_info({})",
          dialect.quote_identifier(&collection)
        ))?;
        let mut rows = stmt.query([])?;
        let mut fields = HashMap::new();
        while let Some(row) = rows.next()? {
          let name: String = row.get(1)?;
          let field_type: String = row.get(2)?;
          fields.insert(
            name.clone(),
            FieldInfo {
              name,
              field_type,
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
      })
      .await
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    let collection = collection.to_string();
    self
      .with_connection(move |conn_guard| {
        let count: i64 =
          conn_guard.query_row(&format!("SELECT COUNT(*) FROM {}", collection), [], |r| {
            r.get(0)
          })?;
        let page_count: i64 = conn_guard
          .query_row(
            &format!(
              "SELECT page_count FROM sqlite_master WHERE name = '{}'",
              collection
            ),
            [],
            |r| r.get(0),
          )
          .unwrap_or(0);
        let page_size: i64 = conn_guard
          .query_row("PRAGMA page_size", [], |r| r.get(0))
          .unwrap_or(4096);
        Ok(CollectionStats {
          name: collection.to_string(),
          document_count: count as u64,
          size_bytes: (page_count * page_size) as u64,
          storage_size_bytes: (page_count * page_size) as u64,
          index_count: 0,
          index_size_bytes: 0,
          average_document_size: if count > 0 {
            (page_count * page_size) / count
          } else {
            0
          } as u64,
        })
      })
      .await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.list_sqlite_indexes(collection).await
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    Ok("sqlite".to_string())
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    Ok(vec!["sqlite".to_string()])
  }
}

#[async_trait]
impl AdminCommands for SqliteProvider {
  async fn execute_raw(&self, query: &str, params: Vec<Value>) -> OrmResult<RawResult> {
    let query = query.to_string();
    self
      .with_connection(move |conn_guard| {
        let mut stmt = conn_guard.prepare(&query)?;
        let column_count = stmt.column_count();

        if column_count == 0 {
          let affected_rows = stmt.execute(rusqlite::params_from_iter(
            params.iter().map(to_sqlite_param),
          ))?;
          return Ok(RawResult {
            columns: vec![],
            rows: vec![],
            affected_rows: affected_rows as u64,
            last_insert_id: None,
          });
        }

        let columns: Vec<String> = (0..column_count)
          .map(|i| stmt.column_name(i).unwrap_or("?").to_string())
          .collect();

        let mut rows = stmt.query(rusqlite::params_from_iter(
          params.iter().map(to_sqlite_param),
        ))?;
        let mut rows_data = Vec::new();
        while let Some(row) = rows.next()? {
          let mut row_values = Vec::new();
          for i in 0..column_count {
            let value: rusqlite::types::Value = row.get(i)?;
            let json_value = match value {
              rusqlite::types::Value::Null => Value::Null,
              rusqlite::types::Value::Integer(i) => Value::Number(i.into()),
              rusqlite::types::Value::Real(f) => Value::Number(
                serde_json::Number::from_f64(f).unwrap_or_else(|| serde_json::Number::from(0)),
              ),
              rusqlite::types::Value::Text(s) => Value::String(s),
              rusqlite::types::Value::Blob(b) => Value::String(format!("<blob {} bytes>", b.len())),
            };
            row_values.push(json_value);
          }
          rows_data.push(row_values);
        }

        let affected_rows = rows_data.len() as u64;

        Ok(RawResult {
          columns,
          rows: rows_data,
          affected_rows,
          last_insert_id: None,
        })
      })
      .await
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    let sql = self.build_create_table_sql(collection);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    let sql = self.build_drop_table_sql(collection);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    let sql = self.build_rename_table_sql(from, to);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    self
      .with_connection(move |conn_guard| {
        let version: String = conn_guard.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
        Ok(version)
      })
      .await
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    let healthy = self.health_check().await?;
    let server_version = self.get_server_version().await?;
    Ok(health_check_details(healthy, server_version))
  }
}

// SQLite is the one SQL provider that can honour this trait: it owns a single
// connection for the provider's whole lifetime, so BEGIN, every operation and
// COMMIT/ROLLBACK run on that same connection. The pooled Postgres and MySQL
// providers cannot, and report NotSupported.
#[async_trait]
impl TransactionControl for SqliteProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    let id = self
      .adapter
      .reserve_transaction("Transaction already active")
      .await?;

    let result = self
      .with_connection(move |conn_guard| {
        conn_guard.execute("BEGIN", [])?;
        Ok(())
      })
      .await;
    if result.is_err() {
      self.adapter.clear_transaction().await;
    }
    result?;
    Ok(id)
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    self.adapter.validate_transaction(&id).await?;

    self
      .with_connection(move |conn_guard| {
        conn_guard.execute("COMMIT", [])?;
        Ok(())
      })
      .await?;
    self.adapter.clear_transaction().await;
    Ok(())
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    self.adapter.validate_transaction(&id).await?;

    self
      .with_connection(move |conn_guard| {
        conn_guard.execute("ROLLBACK", [])?;
        Ok(())
      })
      .await?;
    self.adapter.clear_transaction().await;
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.adapter.is_transaction_active().await)
  }
}

// Savepoints ride the provider's single connection — the same one holding
// the transaction — so all three statements are plain SQL on it.
#[async_trait]
impl SavepointControl for SqliteProvider {
  async fn savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    if !self.adapter.is_transaction_active().await {
      return Err(OrmError::Transaction("no active transaction".to_string()));
    }
    let sql = format!("SAVEPOINT {}", name);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
      .map_err(|e| OrmError::Transaction(format!("savepoint {} failed: {}", name, e)))
  }

  async fn release_savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    if !self.adapter.is_transaction_active().await {
      return Err(OrmError::Transaction("no active transaction".to_string()));
    }
    let sql = format!("RELEASE SAVEPOINT {}", name);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
      .map_err(|e| OrmError::Transaction(format!("release of savepoint {} failed: {}", name, e)))
  }

  async fn rollback_to_savepoint(&self, name: &str) -> OrmResult<()> {
    crate::provider::validate_savepoint_name(name)?;
    if !self.adapter.is_transaction_active().await {
      return Err(OrmError::Transaction("no active transaction".to_string()));
    }
    let sql = format!("ROLLBACK TO SAVEPOINT {}", name);
    self
      .with_connection(move |conn_guard| {
        conn_guard.execute(&sql, [])?;
        Ok(())
      })
      .await
      .map_err(|e| OrmError::Transaction(format!("rollback to savepoint {} failed: {}", name, e)))
  }
}

#[cfg(test)]
mod tests;
