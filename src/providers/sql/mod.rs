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

mod resolver;

pub use resolver::{create_query_builder, dialect_from_connection, SqlDialectResolver};

#[cfg(test)]
mod tests;
