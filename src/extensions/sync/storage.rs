// `Storage` wrapper composing a local store with an optional remote one.
//
// Local first, always: every read and write is answered by the local store, so
// an unreachable remote never fails a write. A write is also appended to a
// durable outbox kept inside the local store, and the outbox is drained to the
// remote when it is reachable. Pulling applies remote changes locally with
// last-write-wins by the configured timestamp field, and deletion tombstones
// kept in the outbox stop a stale remote copy from resurrecting a deleted
// record. A pull is explicit (`pull`, `pull_all`) or automatic on a
// collection's first read in the process (`pull_on_read`).
//
// The copying primitives are `ProviderSync`'s; this wrapper only decides what
// to copy and when. Like `RoutingStorage` it knows no app's collections or
// backend names - both stores and every name are injected at runtime.

use super::config::SyncConfig;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities, SchemaIntrospection, Storage};
use crate::providers::sync::{ProviderSync, SyncOptions};
use crate::query::Filter;
use crate::utils::{compare_timestamps, generate_id, get_document_id};
use async_trait::async_trait;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::Mutex;

// Journal record keys. The outbox is an ordinary collection in the local
// store, so these are the only fixed names; the record's own timestamp field
// and the tombstone marker come from `SyncConfig`.
const ENTRY_ID: &str = "id";
const ENTRY_COLLECTION: &str = "collection";
const ENTRY_RECORD_ID: &str = "record_id";
const ENTRY_OP: &str = "op";
const ENTRY_DOC: &str = "doc";
const ENTRY_OP_UPSERT: &str = "upsert";
const ENTRY_OP_DELETE: &str = "delete";
const ENTRY_QUEUED_AT: &str = "queued_at";
const ENTRY_DRAINED_AT: &str = "drained_at";

fn now_timestamp() -> String {
  chrono::Utc::now().to_rfc3339()
}

// What one `drain` round did. A remote failure is reported, not returned as
// `Err`: being offline is a normal state, and the entries stay queued.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrainReport {
  // Upserts applied to the remote.
  pub pushed: usize,
  // Deletions applied to the remote.
  pub deleted: usize,
  // Entries settled without a remote write (superseded, already absent, or
  // the remote copy won).
  pub skipped: usize,
  // Entries still queued when the round ended.
  pub remaining: usize,
  // The first remote error, when the round stopped early.
  pub failed: Option<String>,
}

// What one `pull` did for a collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullReport {
  // Remote documents that were not present locally.
  pub inserted: usize,
  // Local documents overwritten by a winning remote copy.
  pub updated: usize,
  // Remote documents that lost to the local copy or a tombstone.
  pub skipped: usize,
}

// What one `pull_all` round did across the remote's collections. A collection
// that could not be pulled is named in `failed` and does not abort the round.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullAllReport {
  // Collections pulled in this round (already-pulled ones are skipped).
  pub collections: usize,
  // Sum of `PullReport::inserted` over the pulled collections.
  pub inserted: usize,
  // Sum of `PullReport::updated` over the pulled collections.
  pub updated: usize,
  // Sum of `PullReport::skipped` over the pulled collections.
  pub skipped: usize,
  // Collections whose pull errored (their local copy is kept).
  pub failed: Vec<String>,
}

// Which collections were already pulled in this process, shared by every
// clone of the wrapper. `pull_on_read` pulls a collection on its first read
// only; `in_progress` keeps that pull from recursing into itself.
#[derive(Debug, Default)]
struct PullState {
  in_progress: BTreeSet<String>,
  pulled: BTreeSet<String>,
}

enum DrainStep {
  Applied { pushed: usize, deleted: usize },
  Skipped,
  Failed(String),
}

// The newest deletion tombstone per (collection, record), with every journal
// entry that carries it so a resolved tombstone can be cleared.
#[derive(Debug, Default)]
struct Tombstones {
  entries: BTreeMap<(String, String), Tombstone>,
}

#[derive(Debug)]
struct Tombstone {
  timestamp: Option<Value>,
  entry_ids: Vec<String>,
}

impl Tombstones {
  fn record(
    &mut self,
    collection: &str,
    record_id: &str,
    entry_id: &str,
    timestamp: Option<&Value>,
  ) {
    let tombstone = self
      .entries
      .entry((collection.to_string(), record_id.to_string()))
      .or_insert_with(|| Tombstone {
        timestamp: None,
        entry_ids: Vec::new(),
      });
    if compare_timestamps(timestamp, tombstone.timestamp.as_ref()) == Ordering::Greater {
      tombstone.timestamp = timestamp.cloned();
    }
    tombstone.entry_ids.push(entry_id.to_string());
  }

  fn timestamp(&self, collection: &str, record_id: &str) -> Option<Value> {
    self
      .entries
      .get(&(collection.to_string(), record_id.to_string()))
      .and_then(|tombstone| tombstone.timestamp.clone())
  }

  fn entry_ids(&self, collection: &str, record_id: &str) -> Vec<String> {
    self
      .entries
      .get(&(collection.to_string(), record_id.to_string()))
      .map(|tombstone| tombstone.entry_ids.clone())
      .unwrap_or_default()
  }

  // Whether the tombstone is strictly older than `timestamp`.
  fn is_older_than(&self, collection: &str, record_id: &str, timestamp: Option<&Value>) -> bool {
    match (self.timestamp(collection, record_id), timestamp) {
      (Some(tombstone), Some(timestamp)) => {
        compare_timestamps(Some(&tombstone), Some(timestamp)) == Ordering::Less
      }
      _ => false,
    }
  }

  fn remove(&mut self, collection: &str, record_id: &str) {
    self
      .entries
      .remove(&(collection.to_string(), record_id.to_string()));
  }
}

// A `Storage` that always serves the local store and reconciles with an
// optional remote through a durable outbox.
#[derive(Clone)]
pub struct SyncStorage<L: Storage, R: Storage> {
  local: L,
  // `None` makes the wrapper a plain local store: no outbox, no remote calls.
  remote: Option<R>,
  config: SyncConfig,
  // Pull bookkeeping, shared by clones so one process pulls each collection
  // at most once.
  pull_state: Arc<Mutex<PullState>>,
}

impl<L: Storage, R: Storage> SyncStorage<L, R> {
  pub fn new(local: L, remote: R) -> OrmResult<Self> {
    Self::with_config(local, remote, SyncConfig::default())
  }

  pub fn with_config(local: L, remote: R, config: SyncConfig) -> OrmResult<Self> {
    config.validate()?;
    Ok(Self {
      local,
      remote: Some(remote),
      config,
      pull_state: Arc::default(),
    })
  }

  // No remote: every operation is the local store's and nothing is queued.
  // The `R` type parameter is only a placeholder here.
  pub fn local_only(local: L) -> Self {
    Self {
      local,
      remote: None,
      config: SyncConfig::default(),
      pull_state: Arc::default(),
    }
  }

  // Runtime selection: an injected remote plus JSON configuration. Without a
  // remote the configuration is still parsed and exposed, but no syncing runs.
  pub fn from_json(local: L, remote: Option<R>, value: &Value) -> OrmResult<Self> {
    let config = SyncConfig::from_json(value)?;
    match remote {
      Some(remote) => Self::with_config(local, remote, config),
      None => Ok(Self {
        local,
        remote: None,
        config,
        pull_state: Arc::default(),
      }),
    }
  }

  pub fn local(&self) -> &L {
    &self.local
  }

  pub fn remote(&self) -> Option<&R> {
    self.remote.as_ref()
  }

  pub fn config(&self) -> &SyncConfig {
    &self.config
  }

  fn timestamp_field(&self) -> &str {
    self.config.timestamp_field()
  }

  fn outbox(&self) -> &str {
    self.config.outbox_collection()
  }

  // Give a write a timestamp when it has none, so copies can be ordered. A
  // caller-supplied timestamp is never overwritten.
  fn stamp(&self, doc: Value) -> Value {
    if !self.config.stamp_writes() {
      return doc;
    }
    match doc {
      Value::Object(mut object) => {
        object
          .entry(self.timestamp_field().to_string())
          .or_insert_with(|| Value::String(now_timestamp()));
        Value::Object(object)
      }
      other => other,
    }
  }

  // The timestamp a deletion tombstone is written with: the deleted record's
  // own timestamp when it is ahead of the clock, the current time otherwise.
  // A stale copy carrying that same future timestamp must not win either.
  fn tombstone_timestamp(&self, previous: Option<&Value>) -> Value {
    let now = Value::String(now_timestamp());
    match previous.and_then(|doc| doc.get(self.timestamp_field())) {
      Some(existing) if compare_timestamps(Some(existing), Some(&now)) == Ordering::Greater => {
        existing.clone()
      }
      _ => now,
    }
  }

  fn journal_entry(
    &self,
    collection: &str,
    record_id: &str,
    op: &str,
    doc: Option<&Value>,
    timestamp: Value,
  ) -> Value {
    let mut entry = Map::new();
    entry.insert(ENTRY_ID.to_string(), Value::String(generate_id()));
    entry.insert(
      ENTRY_COLLECTION.to_string(),
      Value::String(collection.to_string()),
    );
    entry.insert(
      ENTRY_RECORD_ID.to_string(),
      Value::String(record_id.to_string()),
    );
    entry.insert(ENTRY_OP.to_string(), Value::String(op.to_string()));
    entry.insert(ENTRY_QUEUED_AT.to_string(), Value::String(now_timestamp()));
    if let Some(doc) = doc {
      entry.insert(ENTRY_DOC.to_string(), doc.clone());
    }
    if op == ENTRY_OP_DELETE {
      entry.insert(
        self.config.tombstone_marker().to_string(),
        Value::Bool(true),
      );
    }
    entry.insert(self.timestamp_field().to_string(), timestamp);
    Value::Object(entry)
  }

  async fn enqueue_upsert(&self, collection: &str, doc: &Value) -> OrmResult<()> {
    let record_id = get_document_id(doc)
      .ok_or_else(|| OrmError::Validation("sync: a queued document has no 'id'".to_string()))?;
    let timestamp = doc
      .get(self.timestamp_field())
      .cloned()
      .unwrap_or_else(|| Value::String(now_timestamp()));
    let entry = self.journal_entry(collection, record_id, ENTRY_OP_UPSERT, Some(doc), timestamp);
    self.enqueue(entry).await
  }

  async fn enqueue_delete(
    &self,
    collection: &str,
    record_id: &str,
    previous: Option<&Value>,
  ) -> OrmResult<()> {
    let timestamp = self.tombstone_timestamp(previous);
    let entry = self.journal_entry(collection, record_id, ENTRY_OP_DELETE, None, timestamp);
    self.enqueue(entry).await
  }

  async fn enqueue(&self, entry: Value) -> OrmResult<()> {
    self.local.insert(self.outbox(), entry).await.map(|_| ())
  }

  // Best-effort drain after a local write: an offline remote only leaves the
  // entry queued.
  async fn after_write(&self) {
    if self.remote.is_none() {
      return;
    }
    match self.drain().await {
      Ok(report) => {
        if let Some(error) = report.failed {
          tracing::warn!(
            %error,
            "sync: remote unavailable; writes stay queued in the outbox"
          );
        }
      }
      Err(error) => {
        tracing::warn!(%error, "sync: outbox drain failed; writes stay queued")
      }
    }
  }

  fn sync_options(&self) -> SyncOptions {
    SyncOptions {
      update_timestamps: false,
      conflict_resolution: self.config.conflict_resolution(),
    }
  }

  fn source_wins(&self, source: Option<&Value>, target: Option<&Value>) -> bool {
    self
      .config
      .conflict_resolution()
      .source_wins(source, target)
  }

  async fn journal_entries(&self) -> OrmResult<Vec<Value>> {
    self.local.find_all(self.outbox()).await
  }

  // Entries still owed to the remote, oldest first. Tombstones that were
  // already drained stay in the journal but are not pending.
  async fn pending_entries(&self) -> OrmResult<Vec<Value>> {
    let mut entries: Vec<Value> = self
      .journal_entries()
      .await?
      .into_iter()
      .filter(|entry| entry.get(ENTRY_DRAINED_AT).is_none())
      .collect();
    entries.sort_by(|a, b| compare_timestamps(a.get(ENTRY_QUEUED_AT), b.get(ENTRY_QUEUED_AT)));
    Ok(entries)
  }

  // How many writes (upserts and undeleted tombstones) still wait for the
  // remote. Drained tombstones are not counted.
  pub async fn pending_count(&self) -> OrmResult<usize> {
    Ok(self.pending_entries().await?.len())
  }

  async fn tombstones(&self) -> OrmResult<Tombstones> {
    let mut tombstones = Tombstones::default();
    for entry in self.journal_entries().await? {
      if entry.get(ENTRY_OP).and_then(Value::as_str) != Some(ENTRY_OP_DELETE) {
        continue;
      }
      let (Some(collection), Some(record_id), Some(entry_id)) = (
        entry.get(ENTRY_COLLECTION).and_then(Value::as_str),
        entry.get(ENTRY_RECORD_ID).and_then(Value::as_str),
        entry.get(ENTRY_ID).and_then(Value::as_str),
      ) else {
        continue;
      };
      tombstones.record(
        collection,
        record_id,
        entry_id,
        entry.get(self.timestamp_field()),
      );
    }
    Ok(tombstones)
  }

  async fn apply_remote(&self, remote: &R, collection: &str, id: &str) -> OrmResult<bool> {
    ProviderSync::sync_entity(remote, &self.local, collection, id, self.sync_options()).await
  }

  // Clear tombstones that a newer write superseded.
  async fn clear_superseded_tombstones(
    &self,
    tombstones: &mut Tombstones,
    collection: &str,
    record_id: &str,
    timestamp: Option<&Value>,
  ) -> OrmResult<()> {
    if !tombstones.is_older_than(collection, record_id, timestamp) {
      return Ok(());
    }
    for entry_id in tombstones.entry_ids(collection, record_id) {
      self.local.delete(self.outbox(), &entry_id).await?;
    }
    tombstones.remove(collection, record_id);
    Ok(())
  }

  async fn clear_tombstones(
    &self,
    tombstones: &mut Tombstones,
    collection: &str,
    record_id: &str,
  ) -> OrmResult<()> {
    for entry_id in tombstones.entry_ids(collection, record_id) {
      self.local.delete(self.outbox(), &entry_id).await?;
    }
    tombstones.remove(collection, record_id);
    Ok(())
  }

  // Push queued writes to the remote. Remote failures stop the round and leave
  // the entries queued; local failures are returned as errors.
  pub async fn drain(&self) -> OrmResult<DrainReport> {
    let mut report = DrainReport::default();
    let Some(remote) = self.remote.as_ref() else {
      return Ok(report);
    };
    loop {
      let entries = self.pending_entries().await?;
      if entries.is_empty() {
        break;
      }
      let batch: Vec<Value> = entries
        .into_iter()
        .take(self.config.drain_batch_size())
        .collect();
      let mut tombstones = self.tombstones().await?;
      let mut progressed = false;
      for entry in batch {
        match self.drain_entry(remote, &entry, &mut tombstones).await? {
          DrainStep::Applied { pushed, deleted } => {
            report.pushed += pushed;
            report.deleted += deleted;
            progressed = true;
          }
          DrainStep::Skipped => {
            report.skipped += 1;
            progressed = true;
          }
          DrainStep::Failed(error) => {
            report.failed = Some(error);
            break;
          }
        }
        if report.failed.is_some() {
          break;
        }
      }
      if report.failed.is_some() || !progressed {
        break;
      }
    }
    report.remaining = self.pending_entries().await?.len();
    Ok(report)
  }

  async fn drain_entry(
    &self,
    remote: &R,
    entry: &Value,
    tombstones: &mut Tombstones,
  ) -> OrmResult<DrainStep> {
    let (Some(entry_id), Some(collection), Some(record_id)) = (
      entry.get(ENTRY_ID).and_then(Value::as_str),
      entry.get(ENTRY_COLLECTION).and_then(Value::as_str),
      entry.get(ENTRY_RECORD_ID).and_then(Value::as_str),
    ) else {
      return Ok(DrainStep::Skipped);
    };
    match entry.get(ENTRY_OP).and_then(Value::as_str) {
      Some(ENTRY_OP_UPSERT) => {
        self
          .drain_upsert(remote, entry_id, collection, record_id, tombstones)
          .await
      }
      Some(ENTRY_OP_DELETE) => {
        self
          .drain_delete(remote, entry_id, collection, record_id)
          .await
      }
      _ => {
        self.local.delete(self.outbox(), entry_id).await?;
        Ok(DrainStep::Skipped)
      }
    }
  }

  async fn drain_upsert(
    &self,
    remote: &R,
    entry_id: &str,
    collection: &str,
    record_id: &str,
    tombstones: &mut Tombstones,
  ) -> OrmResult<DrainStep> {
    let Some(local_doc) = self.local.find_by_id(collection, record_id).await? else {
      // Deleted after it was queued: the tombstone owns the remote side.
      self.local.delete(self.outbox(), entry_id).await?;
      return Ok(DrainStep::Skipped);
    };

    // A newer tombstone already deleted this record: the queued copy is stale.
    let local_ts = local_doc.get(self.timestamp_field()).cloned();
    if let Some(tombstone) = tombstones.timestamp(collection, record_id) {
      if compare_timestamps(Some(&tombstone), local_ts.as_ref()) == Ordering::Greater {
        self.local.delete(self.outbox(), entry_id).await?;
        return Ok(DrainStep::Skipped);
      }
    }

    match remote.find_by_id(collection, record_id).await {
      Ok(Some(remote_doc)) => {
        if !self.source_wins(local_ts.as_ref(), remote_doc.get(self.timestamp_field())) {
          // The remote copy wins: bring it home, then the entry is settled.
          let remote_ts = remote_doc.get(self.timestamp_field()).cloned();
          self.apply_remote(remote, collection, record_id).await?;
          self.local.delete(self.outbox(), entry_id).await?;
          self
            .clear_superseded_tombstones(tombstones, collection, record_id, remote_ts.as_ref())
            .await?;
          return Ok(DrainStep::Skipped);
        }
      }
      Ok(None) => {}
      Err(error) => return Ok(DrainStep::Failed(error.to_string())),
    }

    match ProviderSync::sync_entity(
      &self.local,
      remote,
      collection,
      record_id,
      self.sync_options(),
    )
    .await
    {
      Ok(_) => {
        self.local.delete(self.outbox(), entry_id).await?;
        self
          .clear_superseded_tombstones(tombstones, collection, record_id, local_ts.as_ref())
          .await?;
        Ok(DrainStep::Applied {
          pushed: 1,
          deleted: 0,
        })
      }
      Err(error) => Ok(DrainStep::Failed(error.to_string())),
    }
  }

  async fn drain_delete(
    &self,
    remote: &R,
    entry_id: &str,
    collection: &str,
    record_id: &str,
  ) -> OrmResult<DrainStep> {
    let entry = match self.local.find_by_id(self.outbox(), entry_id).await? {
      Some(entry) => entry,
      None => return Ok(DrainStep::Skipped),
    };
    let tombstone_ts = entry.get(self.timestamp_field()).cloned();
    match remote.find_by_id(collection, record_id).await {
      Err(error) => Ok(DrainStep::Failed(error.to_string())),
      Ok(Some(remote_doc)) => {
        let remote_ts = remote_doc.get(self.timestamp_field()).cloned();
        if compare_timestamps(remote_ts.as_ref(), tombstone_ts.as_ref()) == Ordering::Greater {
          // The remote copy is a newer write than the deletion: it wins, and
          // the tombstone is resolved instead of blocking it forever.
          self.apply_remote(remote, collection, record_id).await?;
          self.local.delete(self.outbox(), entry_id).await?;
          return Ok(DrainStep::Skipped);
        }
        match remote.delete(collection, record_id).await {
          Ok(_) => {
            self.mark_drained(entry_id, &entry).await?;
            Ok(DrainStep::Applied {
              pushed: 0,
              deleted: 1,
            })
          }
          Err(error) => Ok(DrainStep::Failed(error.to_string())),
        }
      }
      Ok(None) => {
        self.mark_drained(entry_id, &entry).await?;
        Ok(DrainStep::Applied {
          pushed: 0,
          deleted: 0,
        })
      }
    }
  }

  // Keep the tombstone for resurrection protection, but stop draining it.
  async fn mark_drained(&self, entry_id: &str, entry: &Value) -> OrmResult<()> {
    let mut updated = entry.clone();
    if let Value::Object(object) = &mut updated {
      object.insert(ENTRY_DRAINED_AT.to_string(), Value::String(now_timestamp()));
    }
    self
      .local
      .update(self.outbox(), entry_id, updated)
      .await
      .map(|_| ())
  }

  // Pull one collection once per process: the bookkeeping shared by
  // `pull_on_read` and `pull_all`. `Ok(None)` means it was already pulled (or
  // is being pulled right now), so nothing ran. A collection counts as pulled
  // after the attempt even when it failed: one attempt per process keeps an
  // offline remote from being retried on every read, and the next process (or
  // an explicit `pull`) retries.
  async fn pull_once(&self, collection: &str) -> OrmResult<Option<PullReport>> {
    {
      let mut state = self.pull_state.lock().await;
      if state.pulled.contains(collection) || state.in_progress.contains(collection) {
        return Ok(None);
      }
      state.in_progress.insert(collection.to_string());
    }
    let result = self.pull(collection).await;
    {
      let mut state = self.pull_state.lock().await;
      state.in_progress.remove(collection);
      state.pulled.insert(collection.to_string());
    }
    result.map(Some)
  }

  // The read path of `pull_on_read`: pull a collection on its first read in
  // this process, before the local store answers. A failed pull is logged and
  // the read degrades to the local copy - an unreachable remote never fails a
  // read, the same posture as the outbox drain.
  async fn pull_before_read(&self, collection: &str) {
    if !self.config.pull_on_read() || self.remote.is_none() || collection == self.outbox() {
      return;
    }
    match self.pull_once(collection).await {
      Ok(_) => {}
      Err(error) => tracing::warn!(
        collection,
        %error,
        "sync: pull on read failed; serving the local copy"
      ),
    }
  }

  // Apply remote changes locally. Last-write-wins by the timestamp field is
  // the default policy; a tombstone always blocks a copy that is not newer,
  // whatever the policy says, so a deletion cannot be resurrected by a stale
  // replica.
  pub async fn pull(&self, collection: &str) -> OrmResult<PullReport> {
    let mut report = PullReport::default();
    let Some(remote) = self.remote.as_ref() else {
      return Ok(report);
    };
    let remote_docs = remote.find_all(collection).await?;
    let mut tombstones = self.tombstones().await?;
    for mut remote_doc in remote_docs {
      let Some(id) = get_document_id(&remote_doc).map(str::to_string) else {
        continue;
      };
      // The local stores address a document by its string id. A BSON ObjectId
      // arrives as extended JSON (`{"$oid": "<hex>"}`) and is rewritten to its
      // hex form before the write: the local insert would otherwise re-key the
      // document with a fresh generated id.
      if remote_doc.get("id").and_then(Value::as_str) != Some(id.as_str()) {
        remote_doc["id"] = Value::String(id.clone());
      }
      let remote_ts = remote_doc.get(self.timestamp_field()).cloned();
      if let Some(tombstone) = tombstones.timestamp(collection, &id) {
        if compare_timestamps(remote_ts.as_ref(), Some(&tombstone)) != Ordering::Greater {
          report.skipped += 1;
          continue;
        }
        // A genuinely newer remote write: the tombstone is resolved.
        self
          .clear_tombstones(&mut tombstones, collection, &id)
          .await?;
      }
      match self.local.find_by_id(collection, &id).await? {
        None => {
          self.local.insert(collection, remote_doc).await?;
          report.inserted += 1;
        }
        Some(local_doc) => {
          if self.source_wins(local_doc.get(self.timestamp_field()), remote_ts.as_ref()) {
            report.skipped += 1;
          } else {
            self.local.update(collection, &id, remote_doc).await?;
            report.updated += 1;
          }
        }
      }
    }
    Ok(report)
  }

  // Pull every collection the remote has: the reverse direction of the outbox
  // drain, for use once at boot. Collections already pulled by this process
  // are skipped (the bookkeeping is shared with `pull_on_read`), and the
  // outbox collection is never pulled - a remote's queue is not this
  // process's. A collection that fails is logged and named in the report
  // instead of aborting the round; only listing the remote can fail the call.
  //
  // The remote must expose its collections (`SchemaIntrospection`), which
  // every shipped provider does.
  pub async fn pull_all(&self) -> OrmResult<PullAllReport>
  where
    R: SchemaIntrospection,
  {
    let mut report = PullAllReport::default();
    let Some(remote) = self.remote.as_ref() else {
      return Ok(report);
    };
    let mut collections: Vec<String> = remote
      .list_collections()
      .await?
      .into_iter()
      .map(|meta| meta.name)
      .filter(|name| !name.starts_with("system.") && name != self.outbox())
      .collect();
    collections.sort();
    collections.dedup();
    for collection in collections {
      match self.pull_once(&collection).await {
        Ok(Some(pulled)) => {
          report.collections += 1;
          report.inserted += pulled.inserted;
          report.updated += pulled.updated;
          report.skipped += pulled.skipped;
        }
        Ok(None) => {}
        Err(error) => {
          tracing::warn!(
            collection,
            %error,
            "sync: pull_all could not pull a collection; keeping the local copy"
          );
          report.failed.push(collection);
        }
      }
    }
    Ok(report)
  }
}

#[async_trait]
impl<L: Storage, R: Storage> Storage for SyncStorage<L, R> {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    if self.remote.is_none() {
      return self.local.insert(collection, doc).await;
    }
    let stored = self.local.insert(collection, self.stamp(doc)).await?;
    self.enqueue_upsert(collection, &stored).await?;
    self.after_write().await;
    Ok(stored)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.pull_before_read(collection).await;
    self.local.find_by_id(collection, id).await
  }

  // The default loops `insert`, which would drain after every row; queue the
  // whole batch first and drain once.
  async fn insert_many(&self, collection: &str, docs: Vec<Value>) -> OrmResult<usize> {
    if self.remote.is_none() {
      return self.local.insert_many(collection, docs).await;
    }
    let mut count = 0;
    for doc in docs {
      let stored = self.local.insert(collection, self.stamp(doc)).await?;
      self.enqueue_upsert(collection, &stored).await?;
      count += 1;
    }
    self.after_write().await;
    Ok(count)
  }

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    self.pull_before_read(collection).await;
    self
      .local
      .find_many(collection, filter, skip, limit, sort_by, sort_asc)
      .await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    if self.remote.is_none() {
      return self.local.update(collection, id, doc).await;
    }
    let stored = self.local.update(collection, id, self.stamp(doc)).await?;
    self.enqueue_upsert(collection, &stored).await?;
    self.after_write().await;
    Ok(stored)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    if self.remote.is_none() {
      return self.local.patch(collection, id, patch).await;
    }
    let stored = self.local.patch(collection, id, self.stamp(patch)).await?;
    self.enqueue_upsert(collection, &stored).await?;
    self.after_write().await;
    Ok(stored)
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    if self.remote.is_none() {
      return self.local.delete(collection, id).await;
    }
    let previous = self.local.find_by_id(collection, id).await?;
    let deleted = self.local.delete(collection, id).await?;
    if deleted {
      self
        .enqueue_delete(collection, id, previous.as_ref())
        .await?;
      self.after_write().await;
    }
    Ok(deleted)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    if self.remote.is_none() {
      return self.local.delete_many(collection, filter).await;
    }
    let affected = self
      .local
      .find_many(collection, filter.as_ref(), None, None, None, true)
      .await?;
    let removed = self.local.delete_many(collection, filter).await?;
    if removed > 0 {
      for doc in affected {
        let Some(id) = get_document_id(&doc) else {
          continue;
        };
        // Only tombstone what really is gone (a concurrent writer may have
        // re-created the row between the read and the delete).
        if self.local.find_by_id(collection, id).await?.is_none() {
          self.enqueue_delete(collection, id, Some(&doc)).await?;
        }
      }
      self.after_write().await;
    }
    Ok(removed)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    if self.remote.is_none() {
      return self.local.update_many(collection, filter, updates).await;
    }
    let affected = self
      .local
      .find_many(collection, filter.as_ref(), None, None, None, true)
      .await?;
    let updated = self
      .local
      .update_many(collection, filter, self.stamp(updates))
      .await?;
    if updated > 0 {
      for doc in affected {
        let Some(id) = get_document_id(&doc) else {
          continue;
        };
        if let Some(latest) = self.local.find_by_id(collection, id).await? {
          self.enqueue_upsert(collection, &latest).await?;
        }
      }
      self.after_write().await;
    }
    Ok(updated)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self.pull_before_read(collection).await;
    self.local.count(collection, filter).await
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    self.pull_before_read(collection).await;
    self.local.aggregate(collection, pipeline).await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    self.local.create_index(collection, index).await?;
    if let Some(remote) = &self.remote {
      if let Err(error) = remote.create_index(collection, index).await {
        tracing::warn!(
          collection,
          %error,
          "sync: remote index creation failed; the local index is kept"
        );
      }
    }
    Ok(())
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    self.local.drop_index(collection, index_name).await?;
    if let Some(remote) = &self.remote {
      if let Err(error) = remote.drop_index(collection, index_name).await {
        tracing::warn!(
          collection,
          %error,
          "sync: remote index drop failed; the local index is kept"
        );
      }
    }
    Ok(())
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.local.list_indexes(collection).await
  }

  async fn health_check(&self) -> OrmResult<bool> {
    if !self.local.health_check().await? {
      return Ok(false);
    }
    match &self.remote {
      Some(remote) => remote.health_check().await,
      None => Ok(true),
    }
  }

  // Only what both stores support: a synced write that the remote cannot
  // apply is not a capability this wrapper can promise.
  fn capabilities(&self) -> ProviderCapabilities {
    let local = self.local.capabilities();
    let Some(remote) = &self.remote else {
      return local;
    };
    let remote = remote.capabilities();
    let mut capabilities = ProviderCapabilities::none();
    for capability in Capability::ALL {
      if local.supports(capability) && remote.supports(capability) {
        capabilities = capabilities.with(capability);
      }
    }
    capabilities
  }
}
