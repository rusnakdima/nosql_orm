# Providers

Choose a concrete provider when its type is known, or use the runtime factory
when the backend comes from configuration. Both work with `Repository<E, P>`.
The [architecture guide](ARCHITECTURE.md) explains the trait bounds and adapters.

## Feature selection

The [manifest](../Cargo.toml) enables `json` by default. `sql` enables
`sql-postgres`, `sql-sqlite` and `sql-mysql` only. `full` includes all
provider features below, **not** the independent `query_cache`, `embedded`,
`inheritance` or `lazy` [extensions](07-features/README.md).

The last column lists what `Storage::capabilities()` advertises for the
concrete type. `ProviderCapabilities::names()` returns the strings below.
They correspond to `Capability::Transactions`, `Capability::Indexes`,
`Capability::Aggregation` and `Capability::RawQueries`. A dash means no
optional capabilities are advertised, not that CRUD is unavailable.

## Runtime factory

Import `connect_backend`, `connect_by_name`, `BackendKind` and `ConnectionParts`
from `nosql_orm::providers`. The [factory](../src/providers/backend.rs)
returns `OrmResult<Arc<dyn StorageBackend>>`. `connect_by_name` parses the
name, then calls `connect_backend(kind, url)`. An unknown name returns
`OrmError::InvalidInput`; a known kind whose feature is disabled returns
`OrmError::NotSupported`.

| Feature | `BackendKind` | Canonical name | Type in `nosql_orm::providers` | Advertised capabilities |
|---|---|---|---|---|
| `json` | `Json` | `json` | `JsonProvider` | `transactions`, `aggregation` |
| `sql-sqlite` | `Sqlite` | `sqlite` | `SqliteProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-postgres` | `Postgres` | `postgres` | `PostgresProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-mysql` | `MySql` | `mysql` | `MySqlProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-mssql` | `Mssql` | `mssql` | `MssqlProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-oracle` | `Oracle` | `oracle` | `OracleProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-duckdb` | `DuckDb` | `duckdb` | `DuckDbProvider` | `transactions`, `indexes`, `raw_queries` |
| `sql-clickhouse` | `ClickHouse` | `clickhouse` | `ClickHouseProvider` | `indexes`, `raw_queries` |
| `mongo` | `Mongo` | `mongodb` | `MongoProvider` | `indexes`, `aggregation` |
| `redis` | `Redis` | `redis` | `RedisProvider` | — |
| `couchdb` | `CouchDb` | `couchdb` | `CouchDbProvider` | — |
| `dynamodb` | `DynamoDb` | `dynamodb` | `DynamoDbProvider` | — |
| `elasticsearch` | `Elasticsearch` | `elasticsearch` | `ElasticsearchProvider` | `raw_queries` |
| `etcd` | `Etcd` | `etcd` | `EtcdProvider` | — |
| `influxdb` | `InfluxDb` | `influxdb` | `InfluxDbProvider` | `raw_queries` |

For example, inside an async function using the [getting started](01-introduction.md)
`User` type:

```rust
use nosql_orm::prelude::Repository;
use nosql_orm::provider::Capability;
use nosql_orm::providers::connect_by_name;

let backend = connect_by_name("json", "./data").await?;
let can_aggregate = backend.as_ref().supports(Capability::Aggregation);
let users: Repository<User, _> = Repository::new(backend);
```

### Address conventions

- **JSON** takes a directory. **SQLite** takes a path, optionally prefixed
  with `sqlite://`. **PostgreSQL**, **MySQL** and **Redis** take connection
  URLs. `BackendKind::address` keeps password-only Redis credentials in
  `:password@` form. `mariadb` parses as `MySql`.
- **SQL Server** takes an ADO connection string
  (`server=tcp:host,1433;user id=…;password=…;database=…`); values carrying a
  parser character are brace-quoted. TLS options (`TrustServerCertificate`,
  a CA) are not composed: pass a full ADO string when the server's
  certificate is not trusted by the host. **Oracle** takes an EZConnect DSN
  (`user/password@//host:1521/service`), **DuckDB** a file path (like
  SQLite, optionally prefixed with `duckdb://`) and **ClickHouse** an HTTP
  URL. `cockroachdb` parses as `Postgres`.
- **MongoDB** and **InfluxDB** use the first URL path component for the
  database, defaulting to `nosql_orm`. **etcd** uses it as a key prefix.
  For etcd and InfluxDB the driver receives the endpoint without that path.
- **CouchDB** and **Elasticsearch** take base URLs. **DynamoDB** receives
  only the endpoint: the factory uses the provider's placeholder credentials.
  For a real account use `DynamoDbProvider::from_config` or
  `connect_with_credentials`. See [NoSQL driver notes](07-features/08b-new-nosql-dbs.md).

## Direct construction

The following types have no separate factory kind. Import paths are relative
to `nosql_orm`. The two SQL aliases use existing drivers, not separate
protocol implementations.

| Feature | Import | Advertised capabilities |
|---|---|---|
| `json` | `providers::JsonTreeProvider` | — |
| `sql-cockroach` | `new_providers::CockroachProvider` (PostgreSQL) | `transactions`, `indexes`, `raw_queries` |
| `sql-mariadb` | `new_providers::MariaDbProvider` (MySQL) | `transactions`, `indexes`, `raw_queries` |
| `pgvector` | `PgVectorProvider` | — |
| `redis-vector` | `RedisVectorProvider` | — |

See [SQL driver notes](07-features/08a-new-sql-dbs.md) for connection
formats and restrictions, and [vector providers](07-features/08c-vector-dbs.md)
for how similarity is computed. The `pgvector` and `redis-vector` features
enable `sql-postgres` and `redis` respectively. Selecting the base backend
through the factory does not construct its vector wrapper.

### Files

`JsonProvider::new(dir).await?` stores each collection in a `<collection>.json`
array under `dir/data` if that directory exists, otherwise under `dir`.
`NOSQL_ORM_DATA_DIR` supplies the parent for relative paths. Collection names
must be nonempty, at most 255 bytes and free of `..`, `/`, `\` and leading dots.
Index declarations persist in `_indexes.json` but do not accelerate scans.
One process owns a folder: a flush is atomic (temp file + rename) and
serialised per collection, but writes made by another process to the same
files are not detected (last whole-file flush wins).
Use `JsonProvider::with_config(config).await?` with
`providers::json::JsonProviderConfig` to attach a structure manifest; the
`JsonCacheConfig` limit is retained for API compatibility and never evicts
documents (the in-memory collection is the source of truth).

`JsonTreeProvider::new(dir)?` is synchronous and stores one file per
document. It persists writes per call and cannot open a transaction. It
shares the flat provider's rules: collection names are one validated path
component, `insert` mints a missing id, `patch` applies `$inc` plus a
shallow merge, and `delete_many(None)` removes every document.

### Connections

- `MongoProvider::connect(uri, database).await?` maps `id` to `_id` and
  translates filters into BSON. For configuration use
  `ProviderConfig::new(uri).with_database(database)` and
  `MongoProvider::from_config(&config).await?`. The provider also exposes
  `create_mongo_index` and `drop_mongo_index`.
  `mongodb+srv` addresses resolve through the driver wherever the OS resolver
  configuration is readable (`/etc/resolv.conf`). Android has no such file, so
  there the provider resolves the SRV/TXT records itself through the platform's
  DNS servers (the readable `*.dns<N>` system properties) and hands the driver
  the expanded address; the connection string is never logged. When the
  platform exposes no readable DNS server, the driver's public resolver preset
  is the last resort.
- `RedisProvider::new(url).await?` stores JSON at `<prefix><collection>:<id>`
  and tracks IDs in a set. `with_prefix` overrides `nosql_orm:`. `publish`
  sends a value to a channel. See [transactions](07-features/07v-transactions.md)
  for the limits of MongoDB and Redis write buffers.
- `SqliteProvider::connect(path).await?`, `PostgresProvider::connect(uri).await?`
  and `MySqlProvider::connect(uri).await?` also support `from_config`,
  `dialect`, `query_builder` and `build_select`.
  `providers::sql::dialect_from_connection` infers a SQL dialect, not a
  factory kind. Use `AdminCommands::execute_raw` for raw commands; the
  language depends on the backend and is not always SQL.

## Working with multiple providers

[`FallbackProvider`](../src/providers/fallback.rs) retries a read against
the secondary on a primary error, timeout or empty result. Its methods are
`find_with_fallback` and `find_all_with_fallback`; it does not mirror writes.
[`ProviderSync`](../src/providers/sync.rs) copies an entity or filtered
collection between stores. For queued offline writes use
[`SyncEngine` or `SyncStorage`](07-features/07y-offline-sync.md).

Next: [repository operations](04-repository.md).
