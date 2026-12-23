// Tests for the sync wrapper: durable offline queueing, draining, pull
// last-write-wins, tombstones, pull-on-read, pull-all and the local-only (no
// remote) shape.

use super::{SyncConfig, SyncStorage};
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{IndexInfo, Storage};
use crate::providers::json::JsonProvider;
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::tempdir;

// A remote that is always down, for the offline paths.
#[derive(Clone)]
struct Broken;

fn offline() -> OrmError {
  OrmError::Provider("remote unavailable".to_string())
}

#[async_trait]
impl Storage for Broken {
  async fn insert(&self, _collection: &str, _doc: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn find_by_id(&self, _collection: &str, _id: &str) -> OrmResult<Option<Value>> {
    Err(offline())
  }

  async fn find_many(
    &self,
    _collection: &str,
    _filter: Option<&Filter>,
    _skip: Option<u64>,
    _limit: Option<u64>,
    _sort_by: Option<&str>,
    _sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    Err(offline())
  }

  async fn update(&self, _collection: &str, _id: &str, _doc: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn patch(&self, _collection: &str, _id: &str, _patch: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn delete(&self, _collection: &str, _id: &str) -> OrmResult<bool> {
    Err(offline())
  }

  async fn delete_many(&self, _collection: &str, _filter: Option<Filter>) -> OrmResult<usize> {
    Err(offline())
  }

  async fn update_many(
    &self,
    _collection: &str,
    _filter: Option<Filter>,
    _updates: Value,
  ) -> OrmResult<usize> {
    Err(offline())
  }

  async fn count(&self, _collection: &str, _filter: Option<&Filter>) -> OrmResult<u64> {
    Err(offline())
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Err(offline())
  }

  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Err(offline())
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(offline())
  }
}

async fn json_provider(dir: &tempfile::TempDir) -> JsonProvider {
  JsonProvider::new(dir.path()).await.expect("json provider")
}

// A remote shaped like MongoProvider's output: documents whose BSON `_id` was
// normalised into `id` and arrives as extended JSON (`{"$oid": "<hex>"}`).
#[derive(Clone)]
struct ObjectIdRemote(Vec<Value>);

#[async_trait]
impl Storage for ObjectIdRemote {
  async fn insert(&self, _collection: &str, _doc: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn find_by_id(&self, _collection: &str, _id: &str) -> OrmResult<Option<Value>> {
    Err(offline())
  }

  async fn find_many(
    &self,
    _collection: &str,
    _filter: Option<&Filter>,
    _skip: Option<u64>,
    _limit: Option<u64>,
    _sort_by: Option<&str>,
    _sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    Ok(self.0.clone())
  }

  async fn update(&self, _collection: &str, _id: &str, _doc: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn patch(&self, _collection: &str, _id: &str, _patch: Value) -> OrmResult<Value> {
    Err(offline())
  }

  async fn delete(&self, _collection: &str, _id: &str) -> OrmResult<bool> {
    Err(offline())
  }

  async fn delete_many(&self, _collection: &str, _filter: Option<Filter>) -> OrmResult<usize> {
    Err(offline())
  }

  async fn update_many(
    &self,
    _collection: &str,
    _filter: Option<Filter>,
    _updates: Value,
  ) -> OrmResult<usize> {
    Err(offline())
  }

  async fn count(&self, _collection: &str, _filter: Option<&Filter>) -> OrmResult<u64> {
    Err(offline())
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Err(offline())
  }

  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Err(offline())
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(offline())
  }
}

fn pull_on_read_config() -> SyncConfig {
  SyncConfig::from_json(&json!({"pull_on_read": true})).expect("pull-on-read config")
}

#[tokio::test]
async fn without_a_remote_the_wrapper_is_plain_local_storage() {
  let dir = tempdir().expect("tempdir");
  let storage: SyncStorage<JsonProvider, Broken> =
    SyncStorage::local_only(json_provider(&dir).await);

  let stored = storage
    .insert("tasks", json!({"id": "t1", "title": "local"}))
    .await
    .expect("insert");
  assert_eq!(stored["id"], json!("t1"));
  // No timestamp is invented and nothing is queued.
  assert!(stored.get("updated_at").is_none());
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("doc")["title"],
    json!("local")
  );
  assert_eq!(storage.pending_count().await.expect("pending"), 0);
  assert!(storage
    .local()
    .find_all("__sync_outbox")
    .await
    .expect("outbox")
    .is_empty());
  assert!(storage.remote().is_none());
}

#[tokio::test]
async fn an_offline_write_is_queued_and_survives_a_restart() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");

  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    Broken,
    SyncConfig::default(),
  )
  .expect("storage");
  let stored = storage
    .insert("tasks", json!({"id": "t1", "title": "offline"}))
    .await
    .expect("an offline write must not fail");
  assert_eq!(stored["id"], json!("t1"));
  assert_eq!(storage.pending_count().await.expect("pending"), 1);
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("doc")["title"],
    json!("offline")
  );
  drop(storage);

  // A fresh wrapper over the same local folder: the outbox was persisted
  // through the local store, not kept in memory.
  let remote = json_provider(&remote_dir).await;
  let restarted = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote.clone(),
    SyncConfig::default(),
  )
  .expect("restarted");
  let report = restarted.drain().await.expect("drain");
  assert_eq!(report.pushed, 1);
  assert_eq!(report.remaining, 0);
  assert_eq!(
    remote
      .find_by_id("tasks", "t1")
      .await
      .expect("remote read")
      .expect("remote doc")["title"],
    json!("offline")
  );
}

#[tokio::test]
async fn drain_pushes_queued_writes_and_clears_the_outbox() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");

  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    Broken,
    SyncConfig::default(),
  )
  .expect("storage");
  storage
    .insert("tasks", json!({"id": "t1", "done": false}))
    .await
    .expect("insert t1");
  storage
    .insert("tasks", json!({"id": "t2", "done": false}))
    .await
    .expect("insert t2");
  storage
    .update("tasks", "t1", json!({"id": "t1", "done": true}))
    .await
    .expect("update t1");
  storage.delete("tasks", "t2").await.expect("delete t2");
  assert_eq!(storage.pending_count().await.expect("pending"), 4);
  drop(storage);

  let remote = json_provider(&remote_dir).await;
  let restarted = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote.clone(),
    SyncConfig::default(),
  )
  .expect("restarted");
  let report = restarted.drain().await.expect("drain");
  assert_eq!(report.pushed, 2);
  assert_eq!(report.skipped, 1);
  assert_eq!(report.deleted, 0);
  assert_eq!(report.remaining, 0);
  assert_eq!(report.failed, None);

  assert_eq!(
    remote
      .find_by_id("tasks", "t1")
      .await
      .expect("remote t1")
      .expect("t1")["done"],
    json!(true)
  );
  assert!(remote
    .find_by_id("tasks", "t2")
    .await
    .expect("remote t2")
    .is_none());

  // Every pending entry is gone; the drained deletion tombstone stays so a
  // stale replica cannot resurrect t2.
  assert_eq!(restarted.pending_count().await.expect("pending"), 0);
  let journal = restarted
    .local()
    .find_all("__sync_outbox")
    .await
    .expect("journal");
  assert_eq!(journal.len(), 1);
  assert_eq!(journal[0]["__tombstone"], json!(true));
  assert!(journal[0].get("drained_at").is_some());
}

#[tokio::test]
async fn pull_applies_remote_changes_with_last_write_wins() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let local = json_provider(&local_dir).await;
  let remote = json_provider(&remote_dir).await;

  local
    .insert(
      "tasks",
      json!({"id": "t1", "title": "local", "updated_at": "2026-01-02T00:00:00Z"}),
    )
    .await
    .expect("seed local");
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "stale", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed remote");
  remote
    .insert("tasks", json!({"id": "t2", "title": "remote only"}))
    .await
    .expect("seed remote t2");

  let storage =
    SyncStorage::with_config(local, remote.clone(), SyncConfig::default()).expect("storage");

  // An older remote copy never overwrites the newer local one.
  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.updated, 0);
  assert_eq!(report.inserted, 1);
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("t1")["title"],
    json!("local")
  );
  assert!(storage
    .find_by_id("tasks", "t2")
    .await
    .expect("read")
    .is_some());

  // A newer remote copy does win.
  remote
    .update(
      "tasks",
      "t1",
      json!({"id": "t1", "title": "fresh", "updated_at": "2026-01-03T00:00:00Z"}),
    )
    .await
    .expect("update remote");
  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.updated, 1);
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("t1")["title"],
    json!("fresh")
  );
}

#[tokio::test]
async fn pull_keeps_a_document_whose_id_is_a_bson_object_id() {
  // MongoProvider normalises `_id` into `id`, so an ObjectId arrives as
  // extended JSON. It is a real document and must not be skipped.
  let local_dir = tempdir().expect("local tempdir");
  let remote = ObjectIdRemote(vec![
    json!({"id": {"$oid": "507f1f77bcf86cd799439011"}, "title": "object id"}),
    json!({"id": "t1", "title": "string id"}),
  ]);
  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote,
    SyncConfig::default(),
  )
  .expect("storage");

  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.inserted, 2, "both id shapes are pulled");
  let doc = storage
    .find_by_id("tasks", "507f1f77bcf86cd799439011")
    .await
    .expect("read")
    .expect("the object-id document");
  assert_eq!(doc["title"], json!("object id"));
  assert_eq!(
    doc["id"],
    json!("507f1f77bcf86cd799439011"),
    "the id is stored in its string form"
  );

  // A second pull updates in place instead of duplicating the document.
  let report = storage.pull("tasks").await.expect("second pull");
  assert_eq!(report.inserted, 0);
  assert_eq!(storage.find_all("tasks").await.expect("all").len(), 2);
}

#[tokio::test]
async fn pull_on_read_fetches_a_collection_on_its_first_read() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let remote = json_provider(&remote_dir).await;
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "remote only", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed remote");

  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote.clone(),
    pull_on_read_config(),
  )
  .expect("storage");

  let rows = storage.find_all("tasks").await.expect("first read");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0]["title"], json!("remote only"));

  // A row written to the remote afterwards is not seen: the collection was
  // pulled once and later reads never re-pull.
  remote
    .insert("tasks", json!({"id": "t2", "title": "later"}))
    .await
    .expect("later remote write");
  let rows = storage.find_all("tasks").await.expect("second read");
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0]["id"], json!("t1"));
}

#[tokio::test]
async fn pull_on_read_merges_with_last_write_wins() {
  // An older remote copy does not overwrite the newer local one.
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let local = json_provider(&local_dir).await;
  let remote = json_provider(&remote_dir).await;
  local
    .insert(
      "tasks",
      json!({"id": "t1", "title": "local", "updated_at": "2026-01-02T00:00:00Z"}),
    )
    .await
    .expect("seed local");
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "stale", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed remote");
  let storage = SyncStorage::with_config(local, remote, pull_on_read_config()).expect("storage");
  let doc = storage
    .find_by_id("tasks", "t1")
    .await
    .expect("read")
    .expect("t1");
  assert_eq!(doc["title"], json!("local"));

  // A newer remote copy overwrites the older local one.
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let local = json_provider(&local_dir).await;
  let remote = json_provider(&remote_dir).await;
  local
    .insert(
      "tasks",
      json!({"id": "t1", "title": "local", "updated_at": "2026-01-02T00:00:00Z"}),
    )
    .await
    .expect("seed local");
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "fresh", "updated_at": "2026-01-03T00:00:00Z"}),
    )
    .await
    .expect("seed remote");
  let storage = SyncStorage::with_config(local, remote, pull_on_read_config()).expect("storage");
  let doc = storage
    .find_by_id("tasks", "t1")
    .await
    .expect("read")
    .expect("t1");
  assert_eq!(doc["title"], json!("fresh"));
}

#[tokio::test]
async fn pull_on_read_keeps_a_tombstoned_row_deleted() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let remote = json_provider(&remote_dir).await;
  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote.clone(),
    pull_on_read_config(),
  )
  .expect("storage");
  storage
    .insert(
      "tasks",
      json!({"id": "t1", "title": "doomed", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("insert");
  storage.delete("tasks", "t1").await.expect("delete");
  assert!(remote
    .find_by_id("tasks", "t1")
    .await
    .expect("remote read")
    .is_none());

  // A stale replica re-appears on the remote; the first read must not
  // resurrect the deleted row.
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "stale", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("stale copy");
  assert!(storage
    .find_by_id("tasks", "t1")
    .await
    .expect("read")
    .is_none());
}

#[tokio::test]
async fn without_pull_on_read_a_read_never_pulls() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let remote = json_provider(&remote_dir).await;
  remote
    .insert("tasks", json!({"id": "t1", "title": "remote only"}))
    .await
    .expect("seed remote");
  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote,
    SyncConfig::default(),
  )
  .expect("storage");

  assert!(storage.find_all("tasks").await.expect("read").is_empty());
  assert!(storage
    .find_by_id("tasks", "t1")
    .await
    .expect("read")
    .is_none());
}

#[tokio::test]
async fn an_unreachable_remote_degrades_to_the_local_copy() {
  let local_dir = tempdir().expect("local tempdir");
  let local = json_provider(&local_dir).await;
  local
    .insert("tasks", json!({"id": "t1", "title": "local"}))
    .await
    .expect("seed local");
  let storage = SyncStorage::with_config(local, Broken, pull_on_read_config()).expect("storage");

  let found = storage
    .find_by_id("tasks", "t1")
    .await
    .expect("an offline pull must not fail a read");
  assert_eq!(found.expect("t1")["title"], json!("local"));
  // The failed attempt is not retried on every read.
  assert!(storage
    .find_by_id("tasks", "t1")
    .await
    .expect("second read")
    .is_some());
}

#[tokio::test]
async fn pull_all_covers_every_remote_collection() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let remote = json_provider(&remote_dir).await;
  remote
    .insert("tasks", json!({"id": "t1", "title": "task"}))
    .await
    .expect("seed tasks");
  remote
    .insert("notes", json!({"id": "n1", "title": "note"}))
    .await
    .expect("seed notes");
  // A remote's own outbox is not this process's queue: it is never pulled.
  remote
    .insert("__sync_outbox", json!({"id": "foreign", "op": "upsert"}))
    .await
    .expect("seed foreign outbox");

  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    remote,
    SyncConfig::default(),
  )
  .expect("storage");
  let report = storage.pull_all().await.expect("pull all");
  assert_eq!(report.collections, 2);
  assert_eq!(report.inserted, 2);
  assert!(report.failed.is_empty());
  assert_eq!(storage.find_all("tasks").await.expect("tasks").len(), 1);
  assert_eq!(storage.find_all("notes").await.expect("notes").len(), 1);
  assert!(storage
    .local()
    .find_all("__sync_outbox")
    .await
    .expect("outbox")
    .is_empty());

  // Every collection is pulled once: a second round has nothing left.
  let report = storage.pull_all().await.expect("second pull all");
  assert_eq!(report.collections, 0);
}

#[tokio::test]
async fn conflict_resolution_is_read_from_the_config() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let local = json_provider(&local_dir).await;
  let remote = json_provider(&remote_dir).await;

  local
    .insert(
      "tasks",
      json!({"id": "t1", "title": "local", "updated_at": "2026-01-02T00:00:00Z"}),
    )
    .await
    .expect("seed local");
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "remote", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed remote");

  // PreferTarget makes the remote authoritative even when it is older.
  let config =
    SyncConfig::from_json(&json!({"conflict_resolution": "prefer_target"})).expect("config");
  let storage = SyncStorage::with_config(local, remote, config).expect("storage");
  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.updated, 1);
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("t1")["title"],
    json!("remote")
  );
}

#[tokio::test]
async fn a_tombstone_prevents_a_stale_remote_copy_from_resurrecting_a_deleted_row() {
  let local_dir = tempdir().expect("local tempdir");
  let remote_dir = tempdir().expect("remote tempdir");
  let local = json_provider(&local_dir).await;
  let remote = json_provider(&remote_dir).await;

  local
    .insert(
      "tasks",
      json!({"id": "t1", "title": "doomed", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed local");
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "doomed", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed remote");

  let storage =
    SyncStorage::with_config(local, remote.clone(), SyncConfig::default()).expect("storage");
  storage.delete("tasks", "t1").await.expect("delete");
  assert!(remote
    .find_by_id("tasks", "t1")
    .await
    .expect("remote read")
    .is_none());

  // A stale replica re-appears on the remote carrying the old timestamp.
  remote
    .insert(
      "tasks",
      json!({"id": "t1", "title": "stale", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("stale copy");

  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.skipped, 1);
  assert!(storage
    .find_by_id("tasks", "t1")
    .await
    .expect("local read")
    .is_none());

  // A genuinely newer remote write is not stale and may resurrect it.
  remote
    .update(
      "tasks",
      "t1",
      json!({"id": "t1", "title": "new", "updated_at": "2999-01-01T00:00:00Z"}),
    )
    .await
    .expect("new remote write");
  let report = storage.pull("tasks").await.expect("pull");
  assert_eq!(report.inserted, 1);
  assert_eq!(
    storage
      .find_by_id("tasks", "t1")
      .await
      .expect("read")
      .expect("resurrected")["title"],
    json!("new")
  );
}

#[tokio::test]
async fn the_journal_uses_the_configured_names() {
  let local_dir = tempdir().expect("local tempdir");
  let config = SyncConfig::new()
    .with_outbox_collection("sync_queue")
    .with_timestamp_field("changed_at")
    .with_tombstone_marker("gone");
  let storage =
    SyncStorage::with_config(json_provider(&local_dir).await, Broken, config).expect("storage");

  storage
    .insert("tasks", json!({"id": "t1", "title": "named"}))
    .await
    .expect("insert");
  assert_eq!(storage.pending_count().await.expect("pending"), 1);
  assert_eq!(
    storage
      .local()
      .count("sync_queue", None)
      .await
      .expect("count queue"),
    1
  );
  assert!(storage
    .local()
    .find_by_id("tasks", "t1")
    .await
    .expect("read")
    .expect("doc")
    .get("changed_at")
    .is_some());
}

#[test]
fn config_parses_from_runtime_json_with_documented_defaults() {
  let defaults = SyncConfig::default();
  assert_eq!(defaults.outbox_collection(), "__sync_outbox");
  assert_eq!(defaults.timestamp_field(), "updated_at");
  assert_eq!(defaults.tombstone_marker(), "__tombstone");
  assert_eq!(defaults.drain_batch_size(), 100);
  assert!(defaults.stamp_writes());
  assert!(!defaults.pull_on_read());
  assert_eq!(
    defaults.conflict_resolution(),
    crate::providers::sync::ConflictResolution::LatestWins
  );
  assert_eq!(
    SyncConfig::from_json(&json!({})).expect("empty config"),
    defaults
  );

  let config = SyncConfig::from_json(&json!({
    "outbox_queue": "ignored",
    "outbox_collection": "queue",
    "timestamp_field": "changed_at",
    "tombstone_marker": "gone",
    "drain_batch_size": 7,
    "conflict_resolution": "prefer_source",
    "stamp_writes": false,
    "pull_on_read": true
  }))
  .expect("config");
  assert_eq!(config.outbox_collection(), "queue");
  assert_eq!(config.timestamp_field(), "changed_at");
  assert_eq!(config.tombstone_marker(), "gone");
  assert_eq!(config.drain_batch_size(), 7);
  assert!(!config.stamp_writes());
  assert!(config.pull_on_read());
  assert_eq!(
    config.conflict_resolution(),
    crate::providers::sync::ConflictResolution::PreferSource
  );

  assert!(SyncConfig::from_json(&json!({"drain_batch_size": 0})).is_err());
  assert!(SyncConfig::from_json(&json!({"outbox_collection": " "})).is_err());
  assert!(SyncConfig::from_json(&json!({"conflict_resolution": "nope"})).is_err());
  assert!(SyncConfig::from_json(&json!({"pull_on_read": "yes"})).is_err());
  assert!(SyncConfig::from_json(&json!("queue")).is_err());
}

// One live integration test: JSON local, MongoDB remote. A live deployment is
// optional - without one the test returns early, like the Mongo provider's own
// live tests.
#[cfg(feature = "mongo")]
#[tokio::test]
async fn syncs_a_json_local_store_with_a_live_mongo_remote() {
  use crate::provider::AdminCommands;
  use crate::providers::mongo::MongoProvider;
  use std::time::Duration;

  let uri = std::env::var("NOSQL_ORM_MONGO_URI")
    .unwrap_or_else(|_| "mongodb://127.0.0.1:27018".to_string());
  let mongo = match tokio::time::timeout(
    Duration::from_secs(3),
    MongoProvider::connect(&uri, "nosql_orm_sync_test"),
  )
  .await
  {
    Ok(Ok(provider)) => provider,
    _ => return,
  };
  match tokio::time::timeout(Duration::from_secs(3), mongo.health_check()).await {
    Ok(Ok(true)) => {}
    _ => return,
  }

  let local_dir = tempdir().expect("local tempdir");
  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    mongo.clone(),
    SyncConfig::default(),
  )
  .expect("storage");
  storage
    .insert(
      "sync_wrapper_live",
      json!({"id": "t1", "title": "from json"}),
    )
    .await
    .expect("insert");

  let remote_doc = mongo
    .find_by_id("sync_wrapper_live", "t1")
    .await
    .expect("mongo read")
    .expect("pushed to mongo");
  assert_eq!(remote_doc["title"], json!("from json"));

  let _ = mongo.drop_collection("sync_wrapper_live").await;
}

// One live pull test: a remote-only MongoDB row reaches the local JSON store
// on its first read. Like the test above it returns early without a live
// deployment.
#[cfg(feature = "mongo")]
#[tokio::test]
async fn pull_on_read_fetches_remote_only_rows_from_a_live_mongo() {
  use crate::provider::AdminCommands;
  use crate::providers::mongo::MongoProvider;
  use std::time::Duration;

  let uri = std::env::var("NOSQL_ORM_MONGO_URI")
    .unwrap_or_else(|_| "mongodb://127.0.0.1:27018".to_string());
  let mongo = match tokio::time::timeout(
    Duration::from_secs(3),
    MongoProvider::connect(&uri, "nosql_orm_sync_test"),
  )
  .await
  {
    Ok(Ok(provider)) => provider,
    _ => return,
  };
  match tokio::time::timeout(Duration::from_secs(3), mongo.health_check()).await {
    Ok(Ok(true)) => {}
    _ => return,
  }

  let _ = mongo.drop_collection("sync_pull_live").await;
  mongo
    .insert(
      "sync_pull_live",
      json!({"id": "r1", "title": "from mongo", "updated_at": "2026-01-01T00:00:00Z"}),
    )
    .await
    .expect("seed mongo");

  let local_dir = tempdir().expect("local tempdir");
  let storage = SyncStorage::with_config(
    json_provider(&local_dir).await,
    mongo.clone(),
    pull_on_read_config(),
  )
  .expect("storage");
  let found = storage
    .find_by_id("sync_pull_live", "r1")
    .await
    .expect("read");
  assert_eq!(
    found.expect("pulled from mongo")["title"],
    json!("from mongo")
  );

  let _ = mongo.drop_collection("sync_pull_live").await;
}
