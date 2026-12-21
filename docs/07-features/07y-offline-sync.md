# Offline-first sync

> Status: **implemented** - `SyncEngine<L, R>` and the durable
> `SyncStorage<L, R>` ship in 0.10.0. Selective sync is **coming soon**.

Work while the network is gone and reconcile when it returns, with automatic
retry. Powers Forge apps that work without a network.

---

## Durable wrapper: `SyncStorage`

`SyncStorage` composes a local store with an optional remote behind one
`Storage` implementation, so a repository, handler or app cannot tell it
apart from a single provider. Every read and write is answered by the local
store; the remote is reached only by the drain and the pull.

```rust
use nosql_orm::sync::{SyncConfig, SyncStorage};

let config = SyncConfig::from_json(&serde_json::json!({
  "outbox_collection": "__sync_outbox",   // default
  "timestamp_field": "updated_at",        // default
  "tombstone_marker": "__tombstone",       // default
  "drain_batch_size": 100,                 // default
  "conflict_resolution": "latest_wins",    // default
  "stamp_writes": true,                    // default
  "pull_on_read": false                   // default
}))?;

let storage = SyncStorage::with_config(local, remote, config)?;

storage.insert("tasks", doc).await?;   // local first, queued, drained if online
storage.pull("tasks").await?;          // remote changes applied locally
storage.pull_all().await?;            // every remote collection, once at boot
storage.drain().await?;               // push whatever is queued
storage.pending_count().await?;        // writes still owed to the remote
```

`SyncStorage::local_only(local)` builds the same type with no remote: the
wrapper is then the local store, nothing is queued and the remote is never
called. `SyncStorage::from_json(local, remote, &value)` selects the shape at
runtime from configuration.

### Behavior

- **Writes** go to the local store first, then to a durable outbox kept
  *inside* that store (the configured outbox collection), then are drained to
  the remote when it is reachable. An unreachable remote never fails a write;
  the entry stays queued, and a restart of the wrapper loses nothing.
- **Drain** pushes queued upserts through `ProviderSync` and deletes queued
  removals. A remote failure stops the round, is reported in
  `DrainReport.failed`, and leaves the entries queued.
- **Pull** applies remote documents locally with last-write-wins by the
  configured timestamp field. `ConflictResolution` selects the policy:
  `LatestWins` (default), `PreferSource` (local always wins) or `PreferTarget`
  (remote always wins).
- **Pull on read** (`pull_on_read`, default off). When on, the first read of a
  collection in this process pulls it from the remote before answering; later
  reads never re-pull. A collection is attempted at most once per process, an
  unreachable remote is logged and the read degrades to the local copy (it
  never fails), and the next process (or an explicit `pull`) retries.
- **Pull all**. `pull_all()` lists the remote's collections and pulls each
  one, sharing the pull-on-read bookkeeping (already-pulled collections are
  skipped) and never pulling the outbox collection. It needs a remote that
  exposes its collections. A collection that fails is logged and reported in
  `PullAllReport::failed` instead of aborting the round.
- **Tombstones.** A local deletion leaves a tombstone in the outbox. A remote
  copy that is not newer than the tombstone can never resurrect the row, even
  after the deletion was pushed. A genuinely newer remote write resolves the
  tombstone and wins.
- Writes that carry no timestamp are stamped with the current time
  (`stamp_writes`, default on) so copies can be ordered; a caller-supplied
  timestamp is kept.

Last-write-wins compares record timestamps, so it assumes reasonably
synchronized clocks across writers. The wrapper knows no app's collections or
backend names: both stores are injected and every name comes from
`SyncConfig`.

## Explicit queue: `SyncEngine`

```rust
use nosql_orm::sync::{SyncEngine, SyncOp};

let sync = SyncEngine::new(local_storage, remote_storage);

// writes local immediately, queues the entry for the remote
sync.enqueue_write("tasks", SyncOp::Insert, doc).await?;
sync.enqueue_write("tasks", SyncOp::Update, updated).await?;
sync.enqueue_write("tasks", SyncOp::Delete, doc).await?;

let synced = sync.sync().await?;   // drains the queue, returns successes
sync.pending_count();              // entries still queued
```

- `SyncStatus`: `Pending`, `Syncing`, `Synced`, `Conflict(String)`,
  `Failed(String)`; `SyncEntry` carries collection, op, doc and status.
- `sync()` applies each entry to the remote. Failures are **re-queued** so
  nothing is lost; only successes are counted in the returned `usize`.
- `SyncEngine<L: Storage, R: Storage>` works over any two providers - e.g.
  JSON local <-> MongoDB remote. Its queue is in memory; use `SyncStorage`
  when the queue must survive a restart.

## Coming soon

- Sync status events and selective sync (per-collection, per-tenant).

## See also

- [07n-cdc.md](07n-cdc.md) - change data capture (event source)
- [07u-multi-tenancy.md](07u-multi-tenancy.md) - multi-tenancy
