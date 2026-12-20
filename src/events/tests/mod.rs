use super::watch::{
  diff_snapshots, document_id, event_matches, watch_polling, Watch, WatchConfig, WatchMode,
};
use crate::cdc::{ChangeEvent, ChangeOp};
use crate::error::OrmError;
use crate::query::Filter;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;

#[cfg(feature = "json")]
use crate::provider::Storage;
#[cfg(feature = "json")]
use crate::providers::json::JsonProvider;

#[cfg(feature = "json")]
async fn storage(dir: &tempfile::TempDir) -> JsonProvider {
  JsonProvider::new(dir.path()).await.expect("json provider")
}

#[cfg(feature = "json")]
async fn recv(watch: &mut Watch) -> ChangeEvent {
  tokio::time::timeout(Duration::from_secs(5), watch.recv())
    .await
    .expect("the watch delivered an event in time")
    .expect("the watch is still open")
}

#[cfg(feature = "json")]
#[tokio::test]
async fn polling_watch_delivers_insert_update_and_delete() {
  let dir = tempfile::tempdir().expect("tempdir");
  let storage = storage(&dir).await;
  let mut watch = watch_polling(
    &storage,
    WatchConfig::new("tasks").with_poll_interval(Duration::from_millis(10)),
  )
  .await
  .expect("watch starts");
  assert_eq!(watch.mode(), WatchMode::Polling);

  storage
    .insert("tasks", json!({"id": "t1", "title": "first"}))
    .await
    .expect("insert");
  let inserted = recv(&mut watch).await;
  assert!(matches!(inserted.op, ChangeOp::Insert));
  assert_eq!(inserted.id, "t1");
  assert!(inserted.before.is_none());
  assert_eq!(inserted.after.expect("after")["title"], json!("first"));

  storage
    .update("tasks", "t1", json!({"id": "t1", "title": "second"}))
    .await
    .expect("update");
  let updated = recv(&mut watch).await;
  assert!(matches!(updated.op, ChangeOp::Update));
  assert_eq!(updated.before.expect("before")["title"], json!("first"));
  assert_eq!(updated.after.expect("after")["title"], json!("second"));

  storage.delete("tasks", "t1").await.expect("delete");
  let deleted = recv(&mut watch).await;
  assert!(matches!(deleted.op, ChangeOp::Delete));
  assert_eq!(deleted.id, "t1");
  assert!(deleted.after.is_none());

  watch.stop().await.expect("clean stop");
}

#[cfg(feature = "json")]
#[tokio::test]
async fn the_watch_filter_selects_documents() {
  let dir = tempfile::tempdir().expect("tempdir");
  let storage = storage(&dir).await;
  let filter = Filter::Eq("room".to_string(), json!("a"));
  let mut watch = watch_polling(
    &storage,
    WatchConfig::new("messages")
      .with_filter(filter)
      .with_poll_interval(Duration::from_millis(10)),
  )
  .await
  .expect("watch starts");

  // A document outside the filter never becomes an event, so the first event
  // the watcher sees is the matching insert even though both polls landed.
  storage
    .insert("messages", json!({"id": "m2", "room": "b"}))
    .await
    .expect("insert other room");
  storage
    .insert("messages", json!({"id": "m1", "room": "a"}))
    .await
    .expect("insert match");
  let inserted = recv(&mut watch).await;
  assert_eq!(inserted.id, "m1");
  assert!(matches!(inserted.op, ChangeOp::Insert));

  // Updating the document out of the filter leaves the watched set: the
  // watcher reports a delete, because it can no longer see the document.
  storage
    .update(
      "messages",
      "m1",
      json!({"id": "m1", "room": "b", "text": "moved"}),
    )
    .await
    .expect("update");
  let left = recv(&mut watch).await;
  assert_eq!(left.id, "m1");
  assert!(matches!(left.op, ChangeOp::Delete));

  watch.stop().await.expect("clean stop");
}

#[cfg(feature = "json")]
#[tokio::test]
async fn a_watch_stops_cleanly() {
  let dir = tempfile::tempdir().expect("tempdir");
  let storage = storage(&dir).await;
  let mut watch = watch_polling(
    &storage,
    WatchConfig::new("tasks").with_poll_interval(Duration::from_millis(10)),
  )
  .await
  .expect("watch starts");

  storage
    .insert("tasks", json!({"id": "t1"}))
    .await
    .expect("insert");
  assert_eq!(recv(&mut watch).await.id, "t1");

  watch.stop().await.expect("clean stop");
  assert!(
    watch.recv().await.is_none(),
    "a stopped watch delivers nothing more"
  );
  storage
    .insert("tasks", json!({"id": "t2"}))
    .await
    .expect("insert after stop");
  assert!(watch.recv().await.is_none());
}

#[cfg(feature = "json")]
#[tokio::test]
async fn a_zero_poll_interval_is_refused() {
  let dir = tempfile::tempdir().expect("tempdir");
  let storage = storage(&dir).await;
  let error = watch_polling(
    &storage,
    WatchConfig::new("tasks").with_poll_interval(Duration::ZERO),
  )
  .await
  .expect_err("zero interval is invalid");
  assert!(matches!(error, OrmError::InvalidInput(_)));
}

#[test]
fn snapshot_diffing_reports_inserts_updates_and_deletes_in_id_order() {
  let before = BTreeMap::from([
    ("a".to_string(), json!({"id": "a", "n": 1})),
    ("b".to_string(), json!({"id": "b", "n": 1})),
    ("c".to_string(), json!({"id": "c", "n": 1})),
  ]);
  let after = BTreeMap::from([
    ("a".to_string(), json!({"id": "a", "n": 2})),
    ("c".to_string(), json!({"id": "c", "n": 1})),
    ("d".to_string(), json!({"id": "d", "n": 1})),
  ]);

  let events = diff_snapshots("items", &before, &after);
  let summary: Vec<(String, &ChangeOp, String)> = events
    .iter()
    .map(|event| (event.id.clone(), &event.op, event.collection.clone()))
    .collect();
  assert_eq!(summary.len(), 3);
  assert_eq!(summary[0].0, "a");
  assert!(matches!(summary[0].1, ChangeOp::Update));
  assert_eq!(summary[1].0, "d");
  assert!(matches!(summary[1].1, ChangeOp::Insert));
  assert_eq!(summary[2].0, "b");
  assert!(matches!(summary[2].1, ChangeOp::Delete));
  assert!(summary
    .iter()
    .all(|(_, _, collection)| collection == "items"));
  assert_eq!(events[0].before.as_ref().expect("before")["n"], json!(1));
  assert_eq!(events[0].after.as_ref().expect("after")["n"], json!(2));
}

#[test]
fn an_unjudgeable_delete_is_delivered_and_a_judged_event_obeys_the_filter() {
  let filter = Filter::Eq("room".to_string(), json!("a"));
  let matching = ChangeEvent::insert("messages", json!({"id": "1", "room": "a"}));
  let other = ChangeEvent::insert("messages", json!({"id": "2", "room": "b"}));
  let anonymous_delete = ChangeEvent {
    op: ChangeOp::Delete,
    collection: "messages".to_string(),
    id: "3".to_string(),
    before: None,
    after: None,
    timestamp: chrono::Utc::now(),
  };
  let judged_delete = ChangeEvent::delete("messages", json!({"id": "4", "room": "b"}));

  assert!(event_matches(Some(&filter), &matching));
  assert!(!event_matches(Some(&filter), &other));
  assert!(event_matches(Some(&filter), &anonymous_delete));
  assert!(!event_matches(Some(&filter), &judged_delete));
  assert!(event_matches(None, &other));
}

#[test]
fn document_ids_prefer_the_orm_convention_and_still_name_other_shapes() {
  assert_eq!(document_id(&json!({"id": "a"})), "a");
  assert_eq!(document_id(&json!({"_id": "b"})), "b");
  assert_eq!(document_id(&json!({"id": 7})), "7");
  assert_eq!(
    document_id(&json!({"name": "no id"})),
    json!({"name": "no id"}).to_string()
  );
}
