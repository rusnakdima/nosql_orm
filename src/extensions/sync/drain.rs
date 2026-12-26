// Outbox draining: pushing queued local upserts and deletions to the remote.

use super::storage::{
  now_timestamp, SyncStorage, ENTRY_COLLECTION, ENTRY_DRAINED_AT, ENTRY_ID, ENTRY_OP,
  ENTRY_OP_DELETE, ENTRY_OP_UPSERT, ENTRY_QUEUED_AT, ENTRY_RECORD_ID,
};
use super::tombstones::Tombstones;
use crate::error::OrmResult;
use crate::provider::Storage;
use crate::providers::sync::ProviderSync;
use crate::utils::compare_timestamps;
use serde_json::Value;
use std::cmp::Ordering;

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

enum DrainStep {
  Applied { pushed: usize, deleted: usize },
  Skipped,
  Failed(String),
}

impl<L: Storage, R: Storage> SyncStorage<L, R> {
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
}
