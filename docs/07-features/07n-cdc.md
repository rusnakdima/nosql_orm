# Change Data Capture

> Status: **implemented** — `ChangeCaptureStorage<P>` ships in 0.10.0.
> Resume tokens and provider-native change feeds are **coming soon**.

CDC records row-level changes (insert/update/delete) as they pass through a
storage wrapper, so consumers can react in real time. Used for local↔cloud
sync, audit trails and event-driven workflows in Forge apps.

---

## Implemented API

```rust
use nosql_orm::cdc::{ChangeCaptureStorage, ChangeEvent, ChangeOp};

let cdc = ChangeCaptureStorage::new(json_provider);
cdc.insert("tasks", doc).await?;

// one-shot consumers
let events: Vec<ChangeEvent> = cdc.drain_changes();   // takes them
let peek: Vec<ChangeEvent> = cdc.peek_changes();      // leaves them

// streaming consumer
let mut stream = cdc.changes_stream();
while let Some(ev) = stream.next().await { /* ... */ }

// bound the log
let cdc = ChangeCaptureStorage::new(inner).with_max_log_size(10_000);
```

`ChangeEvent` carries `op: ChangeOp` (`Insert` / `Update` / `Delete`),
`collection`, `id`, `before: Option<Value>`, `after: Option<Value>` and
`timestamp`. Constructors `ChangeEvent::insert/update/delete` fill the
before/after halves.

Tested by `tests/test_new_features.rs::test_cdc_captures_changes`.

## Watching a collection

`events::watch` turns the same change events into a live feed of one
collection, on every provider:

```rust
use nosql_orm::{watch, WatchConfig, WatchMode};
use nosql_orm::query::Filter;

let mut feed = watch(
  &store,
  WatchConfig::new("chat_messages")
    .with_filter(Filter::Eq("room".into(), serde_json::json!("room-1")))
    .with_poll_interval(std::time::Duration::from_millis(500)),
).await?;

if feed.mode() == WatchMode::ChangeStream {
  // MongoDB change streams are feeding this watch.
}

while let Some(change) = feed.recv().await { /* insert / update / delete */ }
feed.stop().await?; // or drop the handle
```

- MongoDB uses change streams when the deployment supports them (a replica
  set or mongos). A standalone mongod - and every provider without a native
  feed - is polled instead; `watch()` makes that choice and `watch_polling()`
  forces the fallback. `MongoProvider` answers through
  `Storage::open_change_feed`.
- The poll interval defaults to `DEFAULT_POLL_INTERVAL` (1 second) and the
  event buffer to `DEFAULT_EVENT_BUFFER` (256); both are per-watch config.
- The filter narrows what is delivered. Polling diffs the filtered result
  set: a document entering it is an insert, leaving it (updated out or
  deleted) is a delete. A change stream judges each event by its document and
  delivers deletes that carry no document to judge.
- The initial snapshot is not reported; only changes after the watch starts
  become events.

Tested by `src/events/tests/mod.rs` (polling, filter, clean stop) and
`src/providers/mongo/tests/mod.rs` (live deployment, change-stream/fallback
mode, event mapping).

## Coming soon

- Resume tokens for reconnect-safe streams.
- Postgres logical replication as a native feed.

## See also

- [07g-events.md](07g-events.md) — in-process entity events (available now)
- [07p-subscription.md](07p-subscription.md) — real-time subscriptions
