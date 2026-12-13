// Compile-time conformance checks for the feature-gated providers.
//
// Each provider must implement the same trait set as the provider it
// reuses: `Storage`, `SchemaIntrospection`, `AdminCommands` and
// `TransactionControl`. The checks are `#[cfg(feature = "...")]` so the
// default build stays green and `cargo test --all-features` proves every
// provider compiles against the contract. The former Mongo/Json type
// aliases (couchbase/firestore/neo4j/cassandra/pinecone/weaviate/milvus/
// qdrant/chroma/graphql) were removed 2026-12-13 (nosql_orm:task:M1).

#[cfg(any(
  feature = "sql-mssql",
  feature = "sql-oracle",
  feature = "sql-duckdb",
  feature = "sql-clickhouse",
  feature = "couchdb",
  feature = "dynamodb",
  feature = "elasticsearch",
  feature = "influxdb",
  feature = "etcd",
  feature = "redis-vector",
))]
use nosql_orm::provider::{AdminCommands, SchemaIntrospection, Storage, TransactionControl};

#[cfg(any(
  feature = "sql-mssql",
  feature = "sql-oracle",
  feature = "sql-duckdb",
  feature = "sql-clickhouse",
  feature = "couchdb",
  feature = "dynamodb",
  feature = "elasticsearch",
  feature = "influxdb",
  feature = "etcd",
  feature = "redis-vector",
))]
fn assert_contract<P>()
where
  P: Storage + SchemaIntrospection + AdminCommands + TransactionControl,
{
}

#[cfg(feature = "sql-mssql")]
#[test]
fn mssql_provider_satisfies_contract() {
  assert_contract::<nosql_orm::MssqlProvider>();
}

#[cfg(feature = "sql-oracle")]
#[test]
fn oracle_provider_satisfies_contract() {
  assert_contract::<nosql_orm::OracleProvider>();
}

#[cfg(feature = "sql-duckdb")]
#[test]
fn duckdb_provider_satisfies_contract() {
  assert_contract::<nosql_orm::DuckDbProvider>();
}

#[cfg(feature = "sql-clickhouse")]
#[test]
fn clickhouse_provider_satisfies_contract() {
  assert_contract::<nosql_orm::ClickHouseProvider>();
}

#[cfg(feature = "couchdb")]
#[test]
fn couchdb_provider_satisfies_contract() {
  assert_contract::<nosql_orm::CouchDbProvider>();
}

#[cfg(feature = "dynamodb")]
#[test]
fn dynamodb_provider_satisfies_contract() {
  assert_contract::<nosql_orm::DynamoDbProvider>();
}

#[cfg(feature = "elasticsearch")]
#[test]
fn elasticsearch_provider_satisfies_contract() {
  assert_contract::<nosql_orm::ElasticsearchProvider>();
}

#[cfg(feature = "influxdb")]
#[test]
fn influxdb_provider_satisfies_contract() {
  assert_contract::<nosql_orm::InfluxDbProvider>();
}

#[cfg(feature = "etcd")]
#[test]
fn etcd_provider_satisfies_contract() {
  assert_contract::<nosql_orm::EtcdProvider>();
}

#[cfg(feature = "redis-vector")]
#[test]
fn redis_vector_provider_satisfies_contract() {
  assert_contract::<nosql_orm::RedisVectorProvider>();
}
