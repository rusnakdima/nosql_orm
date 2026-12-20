# Multi-database routing

> Status: **implemented** - `RoutingStorage` ships in 0.10.0.

Route each collection to one backend and mirror its writes onto others, with
the routing table supplied at runtime. The wrapper implements the ordinary
`Storage` contract, so a repository or handler cannot tell it apart from a
single provider.

```rust
use nosql_orm::providers::JsonProvider;
use nosql_orm::routing::{MirrorPolicy, RoutingConfig, RoutingStorage};

let config = RoutingConfig::from_json(&serde_json::json!({
  "default": "primary",
  "routes": { "tasks": "analytics" },
  "mirrors": ["backup"]
}))?;

let router = RoutingStorage::with_policy(
  vec![
    ("primary".to_string(), JsonProvider::new(path_a).await?),
    ("analytics".to_string(), JsonProvider::new(path_b).await?),
    ("backup".to_string(), JsonProvider::new(path_c).await?),
  ],
  config,
  MirrorPolicy::BestEffort,
)?;

// Reads and writes for "tasks" go to analytics; "notes" goes to primary.
// Every write is also copied onto backup.
router.insert("tasks", doc).await?;
```

All backends share one type `B: Storage`. To mix provider types behind one
router, register `Arc<dyn StorageBackend>` values: the trait object
implements `Storage` through the crate's reverse adapter.

## Behavior

- **Routing.** A collection uses its explicit route, else the default target.
  A collection with neither is a `Validation` error - nothing is guessed.
- **Reads** go to the routed backend only. There is no implicit fallback: a
  document that exists only on a mirror is invisible through the router.
- **Writes** go to the routed backend first, then to every configured mirror.
  Mirror copies are upserts, so a retry or a drifted mirror heals instead of
  failing with a duplicate.
- **Mirror failures.** Mirrors are not transactional with the primary - there
  is no distributed commit across backends. `MirrorPolicy::BestEffort`
  (the default) logs the failure and returns the primary result;
  `MirrorPolicy::Strict` returns an error, and the caller must read it as
  "applied, replication failed", not "not applied".
- **Indexes** are created and dropped on the primary and the mirrors, so a
  mirror stays queryable; `list_indexes` asks the primary.
- **Capabilities** are the intersection of every backend's, because the
  router cannot promise more than all of them support.

The configuration is plain data - an app supplies its own backend names and
collection names at runtime, and `RoutingStorage` hardcodes none of them.

## See also

- [FallbackProvider](../../src/providers/fallback.rs) - read fallback, a
  different contract: it tries backends in order instead of routing.
- [Offline sync](07y-offline-sync.md) - a durable write queue and a pull, a
  different contract: it reconciles two stores over time instead of copying
  one write.
