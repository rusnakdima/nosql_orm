// Offline-first sync: queue writes durably and reconcile a local store with a
// remote one.
//
// `SyncEngine` is the explicit enqueue API over an in-memory queue.
// `SyncStorage` is the transparent `Storage` wrapper: it writes to the local
// store first, journals the write in a durable outbox kept inside that store,
// and drains the outbox to the remote when it is reachable. Pulling applies
// remote changes locally with last-write-wins, and deletion tombstones block
// stale copies from resurrecting a deleted record.
//
// Nothing here knows an app's collections or backend names: both stores are
// injected and every name comes from `SyncConfig` at runtime.

mod config;
mod drain;
mod engine;
mod pull;
mod storage;
mod tombstones;

pub use config::{
  SyncConfig, DEFAULT_DRAIN_BATCH_SIZE, DEFAULT_OUTBOX_COLLECTION, DEFAULT_TIMESTAMP_FIELD,
  DEFAULT_TOMBSTONE_MARKER,
};
pub use drain::DrainReport;
pub use engine::{SyncEngine, SyncEntry, SyncOp, SyncStatus};
pub use pull::{PullAllReport, PullReport};
pub use storage::SyncStorage;

#[cfg(all(test, feature = "json"))]
mod tests;
