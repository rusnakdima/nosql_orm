// Pulling remote collections into the local store with last-write-wins and
// tombstone resurrection protection.

use super::storage::SyncStorage;
use crate::error::OrmResult;
use crate::provider::{SchemaIntrospection, Storage};
use crate::utils::{compare_timestamps, get_document_id};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeSet;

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
pub(super) struct PullState {
  in_progress: BTreeSet<String>,
  pulled: BTreeSet<String>,
}

impl<L: Storage, R: Storage> SyncStorage<L, R> {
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
  pub(super) async fn pull_before_read(&self, collection: &str) {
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
