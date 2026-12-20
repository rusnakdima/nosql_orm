// Collection watches: deliver change events for one collection.
//
// One API for every provider. `watch()` opens a provider-native change feed
// when the backend has one (`Storage::open_change_feed`, e.g. MongoDB change
// streams on a replica set or mongos) and otherwise polls the collection
// through the ordinary `Storage` API at a configurable interval. The events
// are the same `ChangeEvent`s the CDC wrapper records, so consumers see one
// event vocabulary regardless of how the changes were observed.
//
// Filter semantics differ slightly by mode because the backends can observe
// different things:
// - polling diffs the filtered result set: a document that enters it is an
//   insert, one that changes is an update, and one that leaves it (updated
//   out of the filter or deleted) is a delete;
// - a native change stream judges each event by its document: insert and
//   update events must match, and a delete is delivered when it carries no
//   document to judge (deletes usually only carry the id).
//
// A native feed that fails after it started ends the watch (the error is
// logged and `recv` returns `None`); create a new watch to resume.

use futures_util::Stream;
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::BTreeMap;
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::sync::watch as stop_signal;
use tokio::task::JoinHandle;

use crate::cdc::ChangeEvent;
use crate::error::{OrmError, OrmResult};
use crate::provider::Storage;
use crate::query::Filter;

/// Default interval between polls when the backend has no change feed.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Default number of events buffered between the feed and the consumer.
pub const DEFAULT_EVENT_BUFFER: usize = 256;

/// A provider-native change feed: the ongoing insert/update/delete events of
/// one collection. Providers that cannot stream simply never produce one.
pub type ChangeFeed = Pin<Box<dyn Stream<Item = OrmResult<ChangeEvent>> + Send>>;

/// What to watch and how.
#[derive(Debug, Clone)]
pub struct WatchConfig {
  collection: String,
  filter: Option<Filter>,
  poll_interval: Duration,
  buffer: usize,
}

impl WatchConfig {
  pub fn new(collection: impl Into<String>) -> Self {
    Self {
      collection: collection.into(),
      filter: None,
      poll_interval: DEFAULT_POLL_INTERVAL,
      buffer: DEFAULT_EVENT_BUFFER,
    }
  }

  // Only changes whose document matches the filter are delivered (see the
  // module notes for the exact per-mode semantics).
  pub fn with_filter(mut self, filter: Filter) -> Self {
    self.filter = Some(filter);
    self
  }

  // Used by the polling fallback; a native change feed is pushed, not polled.
  pub fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
    self.poll_interval = poll_interval;
    self
  }

  pub fn with_buffer(mut self, buffer: usize) -> Self {
    self.buffer = buffer;
    self
  }

  pub fn collection(&self) -> &str {
    &self.collection
  }

  pub fn filter(&self) -> Option<&Filter> {
    self.filter.as_ref()
  }

  pub fn poll_interval(&self) -> Duration {
    self.poll_interval
  }

  pub fn buffer(&self) -> usize {
    self.buffer
  }

  fn validate(&self) -> OrmResult<()> {
    if self.collection.is_empty() {
      return Err(OrmError::InvalidInput(
        "watch needs a collection name".to_string(),
      ));
    }
    if self.poll_interval.is_zero() {
      return Err(OrmError::InvalidInput(
        "watch poll interval must be greater than zero".to_string(),
      ));
    }
    if self.buffer == 0 {
      return Err(OrmError::InvalidInput(
        "watch event buffer must be greater than zero".to_string(),
      ));
    }
    Ok(())
  }
}

/// Which mechanism actually feeds a watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchMode {
  /// A provider-native change feed (MongoDB change streams).
  ChangeStream,
  /// Periodic reads of the collection through the ordinary storage API.
  Polling,
}

/// A running watch. Read events with `recv`/`try_recv`, end it with `stop`
/// (or drop it, which aborts the feed).
#[derive(Debug)]
pub struct Watch {
  mode: WatchMode,
  receiver: mpsc::Receiver<ChangeEvent>,
  stop: stop_signal::Sender<bool>,
  task: Option<JoinHandle<()>>,
}

impl Watch {
  pub fn mode(&self) -> WatchMode {
    self.mode
  }

  // Next change event; `None` once the watch has stopped.
  pub async fn recv(&mut self) -> Option<ChangeEvent> {
    self.receiver.recv().await
  }

  // Non-blocking form of `recv`.
  pub fn try_recv(&mut self) -> Option<ChangeEvent> {
    self.receiver.try_recv().ok()
  }

  // Stop the feed and wait for its task to finish. Events already buffered
  // stay readable; no new ones arrive.
  pub async fn stop(&mut self) -> OrmResult<()> {
    let _ = self.stop.send(true);
    match self.task.take() {
      Some(task) => task
        .await
        .map_err(|error| OrmError::Internal(format!("watch task failed: {error}"))),
      None => Ok(()),
    }
  }
}

impl Drop for Watch {
  fn drop(&mut self) {
    let _ = self.stop.send(true);
    if let Some(task) = self.task.take() {
      task.abort();
    }
  }
}

// Watch `collection` through the best mechanism the provider offers:
// change streams when the deployment supports them, polling otherwise.
pub async fn watch<S: Storage>(storage: &S, config: WatchConfig) -> OrmResult<Watch> {
  config.validate()?;
  match storage.open_change_feed(&config.collection).await? {
    Some(feed) => Ok(start_feed(feed, config)),
    None => watch_polling(storage, config).await,
  }
}

// Force the polling fallback, whatever the provider can do natively.
//
// The initial snapshot is taken before this returns and is not reported:
// documents already in the collection are the starting state, only later
// changes become events.
pub async fn watch_polling<S: Storage>(storage: &S, config: WatchConfig) -> OrmResult<Watch> {
  config.validate()?;
  let mut snapshot = load_snapshot(storage, &config).await?;
  let (sender, receiver) = mpsc::channel(config.buffer);
  let (stop, mut stopped) = stop_signal::channel(false);
  let storage = storage.clone();
  let polled = config.clone();
  let task = tokio::spawn(async move {
    let mut ticker = tokio::time::interval(polled.poll_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await; // the first tick resolves immediately
    loop {
      tokio::select! {
        _ = stopped.changed() => break,
        _ = ticker.tick() => {
          let current = match load_snapshot(&storage, &polled).await {
            Ok(current) => current,
            Err(error) => {
              tracing::warn!("watch poll failed, retrying: {error}");
              continue;
            }
          };
          for event in diff_snapshots(&polled.collection, &snapshot, &current) {
            tokio::select! {
              _ = stopped.changed() => return,
              sent = sender.send(event) => if sent.is_err() { return },
            }
          }
          snapshot = current;
        }
      }
    }
  });
  Ok(Watch {
    mode: WatchMode::Polling,
    receiver,
    stop,
    task: Some(task),
  })
}

fn start_feed(feed: ChangeFeed, config: WatchConfig) -> Watch {
  let (sender, receiver) = mpsc::channel(config.buffer);
  let (stop, mut stopped) = stop_signal::channel(false);
  let filter = config.filter;
  let task = tokio::spawn(async move {
    let mut feed = feed;
    loop {
      let item = tokio::select! {
        _ = stopped.changed() => break,
        item = feed.next() => item,
      };
      let Some(item) = item else { break };
      let event = match item {
        Ok(event) => event,
        Err(error) => {
          tracing::warn!("change feed ended: {error}");
          break;
        }
      };
      if !event_matches(filter.as_ref(), &event) {
        continue;
      }
      tokio::select! {
        _ = stopped.changed() => break,
        sent = sender.send(event) => if sent.is_err() { break },
      }
    }
  });
  Watch {
    mode: WatchMode::ChangeStream,
    receiver,
    stop,
    task: Some(task),
  }
}

async fn load_snapshot<S: Storage>(
  storage: &S,
  config: &WatchConfig,
) -> OrmResult<BTreeMap<String, Value>> {
  let docs = storage
    .find_many(
      &config.collection,
      config.filter.as_ref(),
      None,
      None,
      None,
      true,
    )
    .await?;
  Ok(
    docs
      .into_iter()
      .map(|doc| (document_id(&doc), doc))
      .collect(),
  )
}

// Decide whether one change event passes a watch filter. Insert and update
// events are judged by their new document, delete events by the document
// captured before the delete when the backend has one. A delete that carries
// no document cannot be judged and is delivered.
pub(super) fn event_matches(filter: Option<&Filter>, event: &ChangeEvent) -> bool {
  let Some(filter) = filter else { return true };
  match (&event.after, &event.before) {
    (Some(after), _) => filter.matches(after),
    (None, Some(before)) => filter.matches(before),
    (None, None) => true,
  }
}

// The stable identity of a document for snapshot diffing: its `id` (the ORM
// convention, `_id` after a Mongo read), rendered as text so numeric ids work.
pub(super) fn document_id(doc: &Value) -> String {
  match doc.get("id").or_else(|| doc.get("_id")) {
    Some(Value::String(id)) => id.clone(),
    Some(other) => other.to_string(),
    None => doc.to_string(),
  }
}

// Compare two filtered snapshots into change events: inserts and updates in
// id order, then deletes. A document that left the filtered set is a delete,
// because the watcher can no longer see it.
pub(super) fn diff_snapshots(
  collection: &str,
  before: &BTreeMap<String, Value>,
  after: &BTreeMap<String, Value>,
) -> Vec<ChangeEvent> {
  let mut events = Vec::new();
  for (id, doc) in after {
    match before.get(id) {
      None => events.push(ChangeEvent::insert(collection, doc.clone())),
      Some(old) if old != doc => {
        events.push(ChangeEvent::update(collection, old.clone(), doc.clone()))
      }
      Some(_) => {}
    }
  }
  for (id, doc) in before {
    if !after.contains_key(id) {
      events.push(ChangeEvent::delete(collection, doc.clone()));
    }
  }
  events
}
