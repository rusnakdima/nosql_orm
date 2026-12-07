pub mod adapter;
pub mod common;
pub mod executor;
pub mod row;
pub mod utils;

pub use adapter::{
  MySqlDialect, PostgresDialect, SqlDialectStrategy, SqlStorageAdapter, SqliteDialect,
};
pub use executor::SqlExecutor;

#[cfg(feature = "sql-sqlite")]
pub mod sqlite;

#[cfg(feature = "sql-postgres")]
pub mod postgres;

#[cfg(feature = "sql-mysql")]
pub mod mysql;

#[cfg(feature = "sql-mssql")]
pub mod mssql;

#[cfg(feature = "sql-oracle")]
pub mod oracle;

#[cfg(feature = "sql-duckdb")]
pub mod duckdb;

#[cfg(feature = "sql-clickhouse")]
pub mod clickhouse;

#[cfg(feature = "sql-sqlite")]
pub use sqlite::SqliteProvider;

#[cfg(feature = "sql-postgres")]
pub use postgres::PostgresProvider;

#[cfg(feature = "sql-mysql")]
pub use mysql::MySqlProvider;

#[cfg(feature = "sql-mssql")]
pub use mssql::MssqlProvider;

#[cfg(feature = "sql-oracle")]
pub use oracle::OracleProvider;

#[cfg(feature = "sql-duckdb")]
pub use duckdb::DuckDbProvider;

#[cfg(feature = "sql-clickhouse")]
pub use clickhouse::ClickHouseProvider;

use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;

// Class-shaped seam for dialect detection and query-builder creation. The
// free functions below stay as one-line wrappers so existing callers and
// public paths do not change (ADR 0048: expand, then migrate, then contract).
pub struct SqlDialectResolver;

impl SqlDialectResolver {
  pub fn from_connection(connection: &str) -> SqlDialect {
    if connection.starts_with("postgres://") || connection.starts_with("postgresql://") {
      SqlDialect::PostgreSQL
    } else if connection.starts_with("mysql://") {
      SqlDialect::MySQL
    } else if connection.ends_with(".db")
      || connection.ends_with(".sqlite")
      || connection.contains(":memory:")
    {
      SqlDialect::SQLite
    } else {
      SqlDialect::PostgreSQL
    }
  }

  pub fn query_builder(dialect: SqlDialect) -> SqlQueryBuilder {
    SqlQueryBuilder::new(dialect)
  }
}

pub fn dialect_from_connection(connection: &str) -> SqlDialect {
  SqlDialectResolver::from_connection(connection)
}

pub fn create_query_builder(dialect: SqlDialect) -> SqlQueryBuilder {
  SqlDialectResolver::query_builder(dialect)
}

#[cfg(test)]
mod tests;
