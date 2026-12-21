# API Reference (quick)

This is a quick index of the public API. See the source and the other docs
for details.

---

## Prelude (`nosql_orm::prelude::*`)

Selected exports: `Entity`, `EntityMeta`, `FrontendProjection`, `SoftDeletable`,
`Storage`, `StorageBackend`, `SchemaIntrospection`, `AdminCommands`,
`TransactionControl`, `SavepointControl`, `ProviderConfig`, `Filter`, `OrderBy`, `Projection`, `QueryBuilder`,
`SortDirection`, `RelationDef`, `RelationLoader`, `RelationType`,
`RelationValue`, `WithLoaded`, `WithRelations`, `Repository`,
`RelationRepository`, `SyncResult`, `Validate`, `FieldValidator`,
`EmailValidator`, `LengthValidator`, `PatternValidator`, `RangeValidator`,
`ValidationError`, `ValidationResult`, `NosqlIndex`, `NosqlIndexInfo`,
`NosqlIndexType`, `IndexManager`, `Timestamps`, `logging`.

Providers (feature-gated): `JsonProvider`, `JsonTreeProvider`,
`RedisProvider`, `PostgresProvider`, `SqliteProvider`, `MySqlProvider`.
Import `MongoProvider` and `FallbackProvider` from `nosql_orm::providers`.

Macros: `eq_filter`, `ne_filter`, `gt_filter`, `gte_filter`, `lt_filter`,
`lte_filter`, `in_filter`, `and_filter`, `or_filter`, `not_filter`,
`is_null_filter`, `is_not_null_filter`.

Query cache (feature `query_cache`):
`QueryCache`, `CachedResult`, `CacheStats`, `QueryCacheConfig`.

Admin DTOs: `CollectionMeta`, `CollectionSchema`, `CollectionStats`,
`ConnectionHealth`, `IndexInfo`, `PoolStats`, `RawResult`, `TransactionId`.

Errors: `OrmError`, `OrmResult`.

---

## Core types

See [the crate root](../src/lib.rs) for the exact import paths. `ModelHelper`,
`WithValidation`, `SoftDeleteExt` and the opt-in embedded, inheritance and
lazy types are crate-root exports, not prelude items.

- `Entity` / `EntityMeta` / `FrontendProjection`
- `Storage` / `StorageBackend` / `ProviderConfig` / `ProviderCapabilities` /
  `Capability`
- `SchemaIntrospection` / `AdminCommands` / `TransactionControl` / `SavepointControl`
- `Repository<E, P>` / `RelationRepository<E, P>` / `QueryStream<E, P>` /
  `QueryStreamTrait`
- `QueryBuilder` / `Filter` / `Projection` / `OrderBy` / `SortDirection` /
  `Cursor` / `PaginatedResult<T>`
- `RelationDef` / `RelationType` / `RelationValue` / `WithLoaded<E>` /
  `WithRelations`
- `NosqlIndex` / `NosqlIndexInfo` / `NosqlIndexType` / `IndexManager`
- `SqlColumnDef` / `SqlColumnType` / `SqlDialect` / `SqlQueryBuilder` /
  `SqlTableDef` / `SqlPrimaryKey` / `SqlIndexDef` / `SqlIndexType` /
  `SqlOnDelete`
- `Migration` / `MigrationMeta` / `SqlMigration` / `JsonMigration` /
  `JsonMigrationOp` / `JsonPatchOp` /
  `MigrationRunner` / `MigrationSource` / `MigrationLoader` / `SqlFileLoader`
- `OrmError` / `OrmResult<T>`

---

## Error variants

`NotFound`, `Duplicate`, `Serialization`, `Io`, `Provider`, `NotSupported`,
`Relation`, `InvalidQuery`, `InvalidInput`, `Query`, `Connection`,
`Transaction`, `Encryption`, `CascadeRestricted { entity, relation }`,
`Mongo` (mongo), `Redis` (redis), `Validation`, `Internal`, `Timeout`,
`PoolExhausted`, `QueryCancelled`, `ConstraintViolation`, `Deadlock`.
[`OrmResult<T>`](../src/error.rs) is `Result<T, OrmError>`.

---

## Providers

Use `nosql_orm::provider` for `Capability`, `ProviderCapabilities`,
`FieldInfo` and `validate_savepoint_name`. Use `nosql_orm::providers` for
`BackendKind`, `ConnectionParts`, `connect_backend` and `connect_by_name`.
See the [provider matrix and constructors](03-provider.md) for direct
imports and feature requirements.

---

## Wrapper features (always compiled)

- `ChangeCaptureStorage<P>` / `ChangeEvent` / `ChangeOp` — CDC
  (`nosql_orm::cdc`)
- `SubscriptionManager` / `Subscription` / `SubscriptionFilter` /
  `SubscribedStorage<P>` — in-process subscriptions
  (`nosql_orm::subscription`)
- `TenantStorage<P>` — multi-tenancy (`nosql_orm::tenant`)
- `SyncEngine<L, R>` / `SyncOp` / `SyncEntry` / `SyncStatus` and the durable
  `SyncStorage<L, R>` / `SyncConfig` / `DrainReport` / `PullReport` /
  `PullAllReport` - offline sync (`nosql_orm::sync`)
- `EncryptedStorage<P>` / `KeyProvider` / `StaticKeyProvider` — encryption
  at rest (`nosql_orm::encryption`)
- `VectorSearchStorage<P>` / `DistanceMetric` — vector search
  (`nosql_orm::vector_search`)
- `MongoTxStorage<P>` / `RedisTxStorage<P>` — write-buffer transactions
  (`begin_transaction()` / `commit_transaction()` / `rollback_transaction()` /
  `is_transaction_active()`)
- `Analyzer` / `SimpleAnalyzer` / `rank_documents` / `SearchHit` — full-text
  analysis and ranking (`nosql_orm::search`); on `Storage`:
  `search(collection, fields, query)` (best-first),
  `search_ranked(collection, &[(field, weight)], query)`,
  `search_with_analyzer(collection, fields, query, &analyzer)`)
- `ChangeCaptureStorage` events flow into `SubscriptionManager` via
  `SubscribedStorage::poll_changes()`
- `watch()` / `watch_polling()` / `WatchConfig` / `Watch` / `WatchMode` /
  `ChangeFeed` / `DEFAULT_POLL_INTERVAL` / `DEFAULT_EVENT_BUFFER` — live feed
  of one collection's changes on any provider (`nosql_orm::watch`): native
  change streams where the backend has them (`Storage::open_change_feed`),
  polling otherwise

---

## Macros (`nosql_orm_derive`)

`Model`, `OrmEntity`, `Entity`, `ModelHelper`, `Validate`. Attributes listed
in [02-entity.md](02-entity.md) and [07-features/07a-macros.md](07-features/07a-macros.md).

---

## Modules

See [architecture](ARCHITECTURE.md) for module responsibilities.
