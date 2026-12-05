//! Regression for panic-prone SQL row conversion in
//! `nosql_orm/src/providers/sql/row.rs`.
//!
//! PostgreSQL: a NULL cell aborted `row_to_json_postgres` through a
//! non-Option `get`; ZenithDB's `notes` table triggers it via
//! `explorer.documents`.
//!
//! MySQL: `row_to_json_mysql` probed every TEXT cell with `get::<i64>`,
//! which panics inside mysql_common instead of returning `None`.
//!
//! Gated on `ZENITHDB_ALL_BACKENDS` because these need the live services
//! used by `forge/tests/112_zenithdb_all_backends.rs`.

#![cfg(any(feature = "sql-postgres", feature = "sql-mysql"))]

use nosql_orm::prelude::AdminCommands;
use serde_json::Value;

fn all_backends_enabled() -> bool {
  std::env::var("ZENITHDB_ALL_BACKENDS").as_deref() == Ok("1")
}

#[cfg(feature = "sql-postgres")]
#[tokio::test]
async fn postgres_row_to_json_preserves_sql_nulls() {
  if !all_backends_enabled() {
    eprintln!("skipped: set ZENITHDB_ALL_BACKENDS=1 when PostgreSQL is running");
    return;
  }

  let host = std::env::var("ZENITHDB_PG_HOST").unwrap_or_else(|_| "127.0.0.1".into());
  let port: u16 = std::env::var("ZENITHDB_PG_PORT")
    .ok()
    .and_then(|v| v.parse().ok())
    .unwrap_or(5432);
  let db = std::env::var("ZENITHDB_PG_DB").unwrap_or_else(|_| "zenithdb_test".into());
  let user = std::env::var("ZENITHDB_PG_USER").unwrap_or_else(|_| "zenith".into());
  let pass = std::env::var("ZENITHDB_PG_PASS").unwrap_or_else(|_| "zenith".into());
  let url = format!("postgres://{user}:{pass}@{host}:{port}/{db}");
  let provider = match nosql_orm::providers::sql::PostgresProvider::connect(&url).await {
    Ok(p) => p,
    Err(e) => {
      eprintln!("skipped: cannot connect to {url}: {e}");
      return;
    }
  };

  // A private table keeps this test independent of the forge end-to-end
  // test's shared `notes` table.
  let table = format!("null_rows_{}", uuid::Uuid::new_v4().simple());
  provider
    .execute_raw(
      &format!(
        "CREATE TABLE {table} (\
         id TEXT PRIMARY KEY, title TEXT, user_id VARCHAR(64), created_at TEXT, \
         updated_at TEXT, flag BOOL, n4 INT4, n8 INT8, f4 FLOAT4, f8 FLOAT8, \
         raw BYTEA, note TEXT)"
      ),
      Vec::new(),
    )
    .await
    .expect("create test table");

  provider
    .execute_raw(
      &format!("INSERT INTO {table} (id, title, note) VALUES ('nulls-1', 'hello', 'not null')"),
      Vec::new(),
    )
    .await
    .expect("insert row with nulls");

  let result = provider
    .execute_raw(
      &format!("SELECT id, title, user_id, created_at, updated_at, flag, n4, n8, f4, f8, raw, note FROM {table}"),
      Vec::new(),
    )
    .await
    .expect("select nullable row");

  assert_eq!(result.rows.len(), 1, "one row selected");
  let row = &result.rows[0];
  let get = |name: &str| -> Value {
    let idx = result
      .columns
      .iter()
      .position(|c| c == name)
      .unwrap_or_else(|| panic!("missing column {name}"));
    row[idx].clone()
  };

  assert_eq!(get("id"), Value::String("nulls-1".into()));
  assert_eq!(get("title"), Value::String("hello".into()));
  assert_eq!(get("note"), Value::String("not null".into()));
  for column in [
    "user_id",
    "created_at",
    "updated_at",
    "flag",
    "n4",
    "n8",
    "f4",
    "f8",
    "raw",
  ] {
    assert_eq!(
      get(column),
      Value::Null,
      "column {column} must be JSON null"
    );
  }

  provider
    .execute_raw(&format!("DROP TABLE IF EXISTS {table}"), Vec::new())
    .await
    .expect("drop test table");
}

#[cfg(feature = "sql-mysql")]
#[tokio::test]
async fn mysql_row_to_json_handles_text_and_nulls() {
  if !all_backends_enabled() {
    eprintln!("skipped: set ZENITHDB_ALL_BACKENDS=1 when MySQL is running");
    return;
  }

  let host = std::env::var("ZENITHDB_MYSQL_HOST").unwrap_or_else(|_| "127.0.0.1".into());
  let port: u16 = std::env::var("ZENITHDB_MYSQL_PORT")
    .ok()
    .and_then(|v| v.parse().ok())
    .unwrap_or(3306);
  let db = std::env::var("ZENITHDB_MYSQL_DB").unwrap_or_else(|_| "zenithdb_test".into());
  let user = std::env::var("ZENITHDB_MYSQL_USER").unwrap_or_else(|_| "zenith".into());
  let pass = std::env::var("ZENITHDB_MYSQL_PASS").unwrap_or_else(|_| "zenith".into());
  let url = format!("mysql://{user}:{pass}@{host}:{port}/{db}");
  let provider = match nosql_orm::providers::sql::MySqlProvider::connect(&url).await {
    Ok(p) => p,
    Err(e) => {
      eprintln!("skipped: cannot connect to {url}: {e}");
      return;
    }
  };

  let table = format!("row_conv_{}", uuid::Uuid::new_v4().simple());
  provider
    .execute_raw(
      &format!(
        "CREATE TABLE {table} (id VARCHAR(64) PRIMARY KEY, title TEXT, \
         user_id VARCHAR(64), created_at TEXT, updated_at TEXT)"
      ),
      Vec::new(),
    )
    .await
    .expect("create test table");

  provider
    .execute_raw(
      &format!("INSERT INTO {table} (id, title) VALUES ('nulls-1', 'hello')"),
      Vec::new(),
    )
    .await
    .expect("insert row with nulls");

  let result = provider
    .execute_raw(
      &format!("SELECT id, title, user_id, created_at, updated_at FROM {table}"),
      Vec::new(),
    )
    .await
    .expect("select text + nullable row");

  assert_eq!(result.rows.len(), 1, "one row selected");
  let row = &result.rows[0];
  let get = |name: &str| -> Value {
    let idx = result
      .columns
      .iter()
      .position(|c| c == name)
      .unwrap_or_else(|| panic!("missing column {name}"));
    row[idx].clone()
  };

  assert_eq!(get("id"), Value::String("nulls-1".into()));
  assert_eq!(get("title"), Value::String("hello".into()));
  for column in ["user_id", "created_at", "updated_at"] {
    assert_eq!(
      get(column),
      Value::Null,
      "column {column} must be JSON null"
    );
  }

  provider
    .execute_raw(&format!("DROP TABLE IF EXISTS {table}"), Vec::new())
    .await
    .expect("drop test table");
}

#[cfg(feature = "sql-mysql")]
#[ignore = "requires MYSQL_CONNECTION pointing to a disposable MySQL database"]
#[tokio::test]
async fn mysql_collection_names_and_counts_survive_database_specific_column_labels() {
  use nosql_orm::prelude::SchemaIntrospection;
  use nosql_orm::providers::sql::MySqlProvider;

  let url = std::env::var("MYSQL_CONNECTION").expect("disposable database URL");
  let provider = MySqlProvider::connect(url).await.expect("MySQL connection");
  let table = format!("collection_probe_{}", uuid::Uuid::new_v4().simple());
  provider
    .execute_raw(&format!("CREATE TABLE {table} (id INT)"), vec![])
    .await
    .expect("create private fixture table");
  provider
    .execute_raw(&format!("INSERT INTO {table} VALUES (1), (2)"), vec![])
    .await
    .expect("seed fixture table");
  let result = provider.list_collections().await;
  provider
    .drop_collection(&table)
    .await
    .expect("remove private fixture table");
  let rows = result.expect("list collections");
  let row = rows
    .iter()
    .find(|row| row.name == table)
    .expect("SHOW TABLES name");
  assert_eq!(row.document_count, 2);
}
