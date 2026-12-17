# nosql_orm architecture

`nosql_orm` is the workspace's data access layer. Consumers depend on the
storage contract, not on driver APIs. The [crate root](../src/lib.rs) defines
the public modules, derive re-exports and `prelude`. The [provider guide](03-provider.md)
lists supported feature combinations and runtime names.

## From an entity to a document

1. An [entity](../src/entity/) supplies metadata, ID access and conversions
   between a Rust record and a JSON value. Field metadata and the derive
   macros describe the mapping, not the storage mechanism.
2. [`Repository<E, P>`](../src/repository/) binds `E: Entity` to `P: Storage`.
   On insert it validates the entity, supplies a missing ID, serializes it,
   applies timestamps and calls the provider. It converts the result back to
   `E` before dispatching any configured insert event.
3. [`query`](../src/query/) represents filters, sorting and projection.
   `Filter::from_json` parses document filters; `Filter::matches` evaluates
   them in memory. Drivers can also translate filters into native queries.
4. [`RelationRepository`](../src/repository/relations.rs) uses the
   [relation definitions and loaders](../src/relations/) to resolve related
   records. Its eager-loading methods require `WithRelations + SoftDeletable`;
   `repo()` gives access to the underlying repository.
   [Cascade operations](../src/cascade/) coordinate changes across relations
   rather than adding relationship logic to each backend.

## Provider contracts

Import contracts from [`nosql_orm::provider`](../src/provider.rs). Its
implementation modules in [the provider directory](../src/provider/) are
private. The prelude includes the traits and `ProviderConfig`, but not every
helper or [administrative type](../src/admin_types.rs).

| Contract | Responsibility |
|---|---|
| `Storage` | Cloneable, thread-safe document access. Default methods include in-memory search, collect-then-stream reads and an insert loop. |
| `SchemaIntrospection` | Describe collections, statistics, indexes and database names. |
| `AdminCommands` | Manage collections, execute raw commands and report detailed health and server version. |
| `StorageBackend` | Object-safe dispatch for runtime-selected storage and selected administrative operations. |
| `TransactionControl` | Begin, commit or roll back a transaction by ID; `transaction` handles the closure result. |
| `SavepointControl` | Extend `TransactionControl` with named undo points inside an active transaction. |

A provider implementing `Storage + SchemaIntrospection + AdminCommands +
TransactionControl` gets `StorageBackend` through a blanket implementation.
The reverse adapter implements `Storage`, `SchemaIntrospection`,
`AdminCommands` and `TransactionControl` for `Arc<dyn StorageBackend>`, so a
runtime-selected backend works in the same repository, including collection
administration and transactions (the backend must actually support them;
the defaults are `NotSupported`). `SavepointControl` remains available only
on a concrete provider for [savepoints](07-features/07v-transactions.md).

`ProviderCapabilities::none()` is the default. A provider opts into supported
operations with `with(Capability::…)`. A trait implementation alone is not
a guarantee: operations can return `OrmError::NotSupported`. Wrappers may
also advertise fewer capabilities than their inner provider.

## Where behavior belongs

- [Providers](../src/providers/) own connections, persistence and driver
  errors. The [factory](../src/providers/backend.rs) maps names and addresses
  to concrete implementations. [Compatibility exports](../src/new_providers.rs)
  are not a separate set of drivers.
- With both `json` and `mongo` enabled, [`StorageVariant`](../src/providers/variant.rs)
  holds either provider behind one enum. Use the factory for an open-ended
  runtime choice rather than extending this two-provider hand-off.
- [JSON storage](../src/providers/json/) separates configuration, shared
  provider state, document operations, introspection and administration.
  The [structure contract](../src/structure/) validates configured collections.
  [JSON tree storage](../src/providers/json_tree.rs) has a different file layout.
- [Key-value helpers](../src/providers/kv_common.rs) centralize document IDs
  and in-memory filtering, sorting and pagination for drivers that read a
  collection before selecting results.
- [SQL types and builders](../src/sql/) describe statements without opening
  connections. The [SQL executor](../src/providers/sql/executor.rs) supplies
  one `Storage` implementation for `SqlExecutor` drivers. Drivers execute
  statements, map rows, inspect indexes and can override capabilities.
  SQLite, PostgreSQL and MySQL share [`SqlStorageAdapter<D>`](../src/providers/sql/adapter.rs)
  for builder and transaction state. `SqlDialectStrategy` supplies dialect
  rules; each driver owns its connection or pool.
- [Query diagnostics](../src/query/mod.rs) include `QueryAnalyzer`,
  `QueryOptimizer` and `IndexRecommender`. [Schema definitions](../src/schema/),
  [constraints](../src/constraints/) and [index metadata](../src/nosql_index/)
  describe the data model separately from driver-specific execution.
- [Storage wrappers and repository extensions](07-features/README.md)
  compose behavior such as change capture, encryption and tenant filtering.
  [Migrations](07-features/07e-migrations.md) own version records and rollback,
  not the drivers. The [API reference](09-api-reference.md) lists the main
  imports and error types.

## Verification

[Public API checks](../tests/ci_check.rs) exercise consumer imports.
[Provider conformance](../tests/test_provider_conformance.rs) checks behavior;
[feature-gated contract checks](../tests/test_new_provider_conformance.rs)
check trait bounds for enabled drivers. Neither a successful compile nor a
skipped integration test proves a live connection. Use the relevant
[integration suite](../tests/) with its feature and test service enabled.
