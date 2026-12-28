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
use super::pull::PullState;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities, Storage};
use crate::providers::sync::{ProviderSync, SyncOptions};
use crate::query::Filter;
use crate::utils::{generate_id, get_document_id};
use async_trait::async_trait;
use serde_json::{Map, Value};
use std::sync::Arc;
use tokio::sync::Mutex;

// Journal record keys. The outbox is an ordinary collection in the local
// store, so these are the only fixed names; the record's own timestamp field
// and the tombstone marker come from `SyncConfig`.
pub(super) const ENTRY_ID: &str = "id";
pub(super) const ENTRY_COLLECTION: &str = "collection";
pub(super) const ENTRY_RECORD_ID: &str = "record_id";
pub(super) const ENTRY_OP: &str = "op";
const ENTRY_DOC: &str = "doc";
pub(super) const ENTRY_OP_UPSERT: &str = "upsert";
pub(super) const ENTRY_OP_DELETE: &str = "delete";
pub(super) const ENTRY_QUEUED_AT: &str = "queued_at";
pub(super) const ENTRY_DRAINED_AT: &str = "drained_at";

pub(super) fn now_timestamp() -> String {
  chrono::Utc::now().to_rfc3339()
}

// A `Storage` that always serves the local store and reconciles with an
// optional remote through a durable outbox.
#[derive(Clone)]
pub struct SyncStorage<L: Storage, R: Storage> {
  pub(super) local: L,
  // `None` makes the wrapper a plain local store: no outbox, no remote calls.
  pub(super) remote: Option<R>,
  pub(super) config: SyncConfig,
  // Pull bookkeeping, shared by clones so one process pulls each collection
  // at most once.
  pub(super) pull_state: Arc<Mutex<PullState>>,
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

  pub(super) fn timestamp_field(&self) -> &str {
    self.config.timestamp_field()
  }

  pub(super) fn outbox(&self) -> &str {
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

  pub(super) fn sync_options(&self) -> SyncOptions {
    SyncOptions {
      update_timestamps: false,
      conflict_resolution: self.config.conflict_resolution(),
    }
  }

  pub(super) fn source_wins(&self, source: Option<&Value>, target: Option<&Value>) -> bool {
    self
      .config
      .conflict_resolution()
      .source_wins(source, target)
  }

  pub(super) async fn journal_entries(&self) -> OrmResult<Vec<Value>> {
    self.local.find_all(self.outbox()).await
  }

  pub(super) async fn apply_remote(
    &self,
    remote: &R,
    collection: &str,
    id: &str,
  ) -> OrmResult<bool> {
    ProviderSync::sync_entity(remote, &self.local, collection, id, self.sync_options()).await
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
