// Deletion tombstones tracked in the outbox journal to stop stale copies
// from resurrecting deleted records.

use super::storage::{
  now_timestamp, SyncStorage, ENTRY_COLLECTION, ENTRY_ID, ENTRY_OP, ENTRY_OP_DELETE,
  ENTRY_RECORD_ID,
};
use crate::error::OrmResult;
use crate::provider::Storage;
use crate::utils::compare_timestamps;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

// The newest deletion tombstone per (collection, record), with every journal
// entry that carries it so a resolved tombstone can be cleared.
#[derive(Debug, Default)]
pub(super) struct Tombstones {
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

  pub(super) fn timestamp(&self, collection: &str, record_id: &str) -> Option<Value> {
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

impl<L: Storage, R: Storage> SyncStorage<L, R> {
  // The timestamp a deletion tombstone is written with: the deleted record's
  // own timestamp when it is ahead of the clock, the current time otherwise.
  // A stale copy carrying that same future timestamp must not win either.
  pub(super) fn tombstone_timestamp(&self, previous: Option<&Value>) -> Value {
    let now = Value::String(now_timestamp());
    match previous.and_then(|doc| doc.get(self.timestamp_field())) {
      Some(existing) if compare_timestamps(Some(existing), Some(&now)) == Ordering::Greater => {
        existing.clone()
      }
      _ => now,
    }
  }

  pub(super) async fn tombstones(&self) -> OrmResult<Tombstones> {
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

  // Clear tombstones that a newer write superseded.
  pub(super) async fn clear_superseded_tombstones(
    &self,
    tombstones: &mut Tombstones,
    collection: &str,
    record_id: &str,
    timestamp: Option<&Value>,
  ) -> OrmResult<()> {
    if !tombstones.is_older_than(collection, record_id, timestamp) {
      return Ok(());
    }
    self
      .clear_tombstones(tombstones, collection, record_id)
      .await
  }

  pub(super) async fn clear_tombstones(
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
}
