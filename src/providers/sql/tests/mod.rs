use super::utils::{statement_kind, StatementKind};
use super::{create_query_builder, dialect_from_connection, SqlDialectResolver};
use crate::sql::types::SqlDialect;

#[test]
fn select_is_a_read() {
  assert_eq!(statement_kind("SELECT * FROM users"), StatementKind::Read);
}

#[test]
fn lower_case_and_leading_space_are_reads() {
  assert_eq!(
    statement_kind("  \n select id from users"),
    StatementKind::Read
  );
}

#[test]
fn leading_line_comment_does_not_hide_the_keyword() {
  assert_eq!(
    statement_kind("-- a comment\nSELECT 1"),
    StatementKind::Read
  );
}

#[test]
fn leading_block_comment_does_not_hide_the_keyword() {
  assert_eq!(
    statement_kind("/* a comment */ SHOW TABLES"),
    StatementKind::Read
  );
}

#[test]
fn other_row_returning_statements_are_reads() {
  for sql in [
    "WITH recent AS (SELECT id FROM users) SELECT * FROM recent",
    "EXPLAIN SELECT 1",
    "VALUES (1), (2)",
    "TABLE users",
    "PRAGMA table_info(users)",
    "DESCRIBE users",
  ] {
    assert_eq!(statement_kind(sql), StatementKind::Read, "{sql}");
  }
}

#[test]
fn plain_writes_are_writes() {
  for sql in [
    "INSERT INTO users (id) VALUES ('a')",
    "UPDATE users SET name = 'b'",
    "DELETE FROM users",
    "CREATE TABLE users (id TEXT)",
    "ALTER TABLE users ADD COLUMN name TEXT",
    "DROP TABLE users",
  ] {
    assert_eq!(statement_kind(sql), StatementKind::Write, "{sql}");
  }
}

#[test]
fn a_write_with_returning_returns_rows() {
  assert_eq!(
    statement_kind("INSERT INTO users (id) VALUES ('a') RETURNING id"),
    StatementKind::Read
  );
  assert_eq!(
    statement_kind("update users set name = 'b' returning *"),
    StatementKind::Read
  );
}

#[test]
fn sql_dialect_resolver_wrappers_match_the_new_associated_functions() {
  for connection in [
    "postgres://localhost/app",
    "postgresql://localhost/app",
    "sqlite://./app.db",
    "/tmp/app.sqlite",
    "file::memory:?cache=shared",
    "mysql://localhost/app",
    "mongodb://localhost:27017",
    "redis://localhost:6379",
    "an-unknown-driver",
  ] {
    assert_eq!(
      dialect_from_connection(connection),
      SqlDialectResolver::from_connection(connection),
      "dialect mismatch for {connection}"
    );
  }

  // SqlQueryBuilder exposes its dialect (the only state it holds), so compare
  // the resolved dialect rather than requiring a PartialEq impl on the builder.
  for dialect in [
    SqlDialect::PostgreSQL,
    SqlDialect::SQLite,
    SqlDialect::MySQL,
  ] {
    assert_eq!(
      create_query_builder(dialect).dialect(),
      SqlDialectResolver::query_builder(dialect).dialect(),
      "builder dialect mismatch for {dialect:?}"
    );
  }
}

#[cfg(feature = "sql-sqlite")]
#[tokio::test]
async fn sqlite_statement_failure_keeps_the_open_connection_usable() {
  use super::SqliteProvider;
  use crate::{error::OrmError, provider::AdminCommands};

  let db = SqliteProvider::connect(":memory:").await.unwrap();
  let failure = db
    .execute_raw("SELECT * FROM missing_fixture", vec![])
    .await;
  assert!(matches!(failure, Err(OrmError::Query(reason)) if reason.contains("missing_fixture")));
  let result = db
    .execute_raw("SELECT 7 AS qty, 8 AS price", vec![])
    .await
    .unwrap();
  assert_eq!(result.columns, ["qty", "price"]);
  assert_eq!(
    result.rows,
    [vec![serde_json::json!(7), serde_json::json!(8)]]
  );
  let missing = tempfile::tempdir().unwrap();
  let absent = missing.path().join("absent.db");
  assert!(matches!(
    SqliteProvider::open(absent.to_str().unwrap(), true).await,
    Err(OrmError::Connection(_))
  ));
  assert!(!absent.exists());
}
