# Feature guides

Use the [provider matrix](../03-provider.md) for Cargo flags and backend
capabilities. A module name is not necessarily a Cargo feature.

## Records and schema

- [Derive macros](07a-macros.md) and [validators](07b-validators.md)
- [Soft delete](07c-soft-delete.md), [timestamps](07d-timestamps.md) and [events](07g-events.md)
- [Migrations and rollback](07e-migrations.md), [indexes](07f-indexes.md) and [SQL utilities](07r-sql.md)
- [Cascade operations](07h-cascade.md)

## Opt-in extensions

| Cargo feature | Guide |
|---|---|
| `lazy` | [Load relations on access](07i-lazy.md) |
| `embedded` | [Flatten embedded records and rewrite nested filters](07j-embedded.md) |
| `inheritance` | [Scope queries by discriminator and read parent tables](07k-inheritance.md) |
| `query_cache` | [Cache query results](07q-cache.md) |

## Reads and writes

- [Text search](07l-search.md), [aggregation](07m-aggregation.md) and [vector similarity](07t-vector-search.md)
- [Query logging](07s-logging.md) and [streaming results](07x-streaming.md)
- [Transactions and savepoints](07v-transactions.md) and [batch operations](07w-batch-operations.md)
- [Change capture](07n-cdc.md), [in-process subscriptions](07p-subscription.md) and [offline sync](07y-offline-sync.md)
- [Tenant isolation](07u-multi-tenancy.md) and [field encryption](07z-encryption.md)
- [Multi-database routing](07aa-multi-db-routing.md) and [hub schema sync (`forge-sync`)](07ab-hub-sync.md)

## Driver notes

- [SQL dialects and driver limitations](08a-new-sql-dbs.md)
- [Document, key-value and time-series backends](08b-new-nosql-dbs.md)
- [PostgreSQL and Redis vector providers](08c-vector-dbs.md)

[Back to the guide index](../00-table-of-contents.md)
