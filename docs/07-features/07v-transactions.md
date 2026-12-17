# Transactions

Use a concrete provider implementing `TransactionControl`. The
[runtime factory](../03-provider.md) exposes document and administration
operations, not transaction handles. A provider can implement the trait
but return `OrmError::NotSupported` when asked to open a transaction.

---

## Implemented API

```rust
use nosql_orm::provider::TransactionControl;

let tx = storage.begin_transaction().await?;
// ... writes ...
storage.commit_transaction(tx).await?;
// To discard the writes, call rollback_transaction(tx) instead of commit.

assert!(!storage.is_transaction_active().await?);
```

`Repository<E, P>` exposes the same four methods (see
`src/repository/transaction.rs`).

### Closure helper

```rust
use nosql_orm::provider::Storage;

let value = storage.transaction(|_tx| async {
  storage.insert("tasks", doc).await?;
  Ok(42)                       // -> commit, returns 42
}).await?;                     // Err(...) -> rollback, error re-raised

```

If commit fails, the helper attempts rollback. If rollback also fails,
the transaction error includes both failures.

### Savepoints (nested transactions)

```rust
use nosql_orm::provider::{SavepointControl, TransactionControl};

let tx = storage.begin_transaction().await?;
storage.savepoint("step_1").await?;
// ... writes ...
storage.rollback_to_savepoint("step_1").await?;   // undo this step only
storage.release_savepoint("step_1").await?;

// Closure form: RELEASE on Ok, ROLLBACK TO on Err, outer tx stays active.
let kept = storage
  .savepoint_transaction("step_2", || async { /* ... */ Ok(42) })
  .await?;
storage.commit_transaction(tx).await?;
```

Savepoint names are interpolated into SQL, so only
`[A-Za-z_][A-Za-z0-9_]*` is accepted — anything else is `InvalidInput`
before a statement runs. Savepoint support requires an active transaction.

### Who supports what

| Provider | Answer | Mechanism |
|---|---|---|
| `JsonProvider` | File backup | One active transaction; `begin_transaction` snapshots every `.json` collection file in the directory collections are written to (including a nested `data/`) plus `_indexes.json`, and rollback restores that snapshot and removes collections created since. Whole-file copies, so cost grows with the data set; meant for short, rarely used units of work. |
| `JsonTreeProvider` | `NotSupported` | Writes persist per call. |
| SQLite | ✅ transactions + savepoints | one connection held for the tx (`Capability::Transactions`) |
| PostgreSQL | ✅ transactions + savepoints | dedicated pooled connection, `BEGIN`/`COMMIT`/`ROLLBACK` |
| MySQL | ✅ transactions + savepoints | dedicated pooled connection, `START TRANSACTION` |
| MongoDB | ⛔ `NotSupported` | would need a session; says so instead of pretending |
| Redis | ⛔ `NotSupported` | write-buffer `RedisTxStorage` is the alternative |

For other drivers see the [capability matrix](../03-provider.md).
`MongoTxStorage` and `RedisTxStorage` are aliases of one write buffer
(`WriteBufferStorage`), not server transactions. It implements
`TransactionControl` with a `TransactionId` and queues inserts, updates,
patches, deletes and the bulk methods; reads go to the inner store and do
not see pending writes. Rollback discards pending operations; a failed
commit may already have applied earlier operations in the queue.

Tested by `tests/test_new_features.rs::test_json_transactions_commit` /
`_rollback`, the rollback suites in `tests/test_provider_conformance.rs`,
`tests/test_transaction_helper.rs` (closure helper) and
`tests/test_savepoints.rs` (savepoints, `sql-sqlite`).

## See also

- [03-provider.md](../03-provider.md) — providers
- [04-repository.md](../04-repository.md) — repository
