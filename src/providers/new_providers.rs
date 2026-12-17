// Compatibility aliases for the provider implementations living elsewhere in
// `crate::providers` (the canonical paths). Kept for code that referenced the
// former coming-soon stubs via `nosql_orm::new_providers::*`; nothing new
// should be added here.

#[cfg(feature = "sql-mssql")]
pub type MssqlProvider = crate::providers::sql::MssqlProvider;
#[cfg(feature = "sql-oracle")]
pub type OracleProvider = crate::providers::sql::OracleProvider;
#[cfg(feature = "sql-cockroach")]
pub type CockroachProvider = crate::providers::sql::PostgresProvider;
#[cfg(feature = "sql-duckdb")]
pub type DuckDbProvider = crate::providers::sql::DuckDbProvider;
#[cfg(feature = "sql-clickhouse")]
pub type ClickHouseProvider = crate::providers::sql::ClickHouseProvider;
#[cfg(feature = "sql-mariadb")]
pub type MariaDbProvider = crate::providers::sql::MySqlProvider;

#[cfg(feature = "couchdb")]
pub type CouchDbProvider = crate::providers::couchdb::CouchDbProvider;
#[cfg(feature = "dynamodb")]
pub type DynamoDbProvider = crate::providers::dynamodb::DynamoDbProvider;
#[cfg(feature = "elasticsearch")]
pub type ElasticsearchProvider = crate::providers::elasticsearch::ElasticsearchProvider;
#[cfg(feature = "influxdb")]
pub type InfluxDbProvider = crate::providers::influxdb::InfluxDbProvider;
#[cfg(feature = "etcd")]
pub type EtcdProvider = crate::providers::etcd::EtcdProvider;

#[cfg(feature = "redis-vector")]
pub type RedisVectorProvider = crate::providers::redis_vector::RedisVectorProvider;
