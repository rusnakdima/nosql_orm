#![cfg(feature = "json")]

use nosql_orm::prelude::{Filter, Storage, TransactionControl};
use nosql_orm::providers::JsonProvider;
use serde_json::json;

#[tokio::test]
async fn failed_write_cannot_leak_to_cache_or_a_later_flush() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","quantity":1,"revision":1});
  db.insert("items", row.clone()).await.unwrap();
  let file = dir.path().join("items.json");
  let backup = dir.path().join("previous");
  std::fs::rename(&file, &backup).unwrap();
  std::fs::create_dir(&file).unwrap();
  assert!(db
    .update_if_unchanged("items", "a", &row, json!({"quantity":4}))
    .await
    .is_err());
  assert_eq!(db.find_all("items").await.unwrap(), vec![row.clone()]);
  assert!(db.patch("items", "a", json!({"quantity":4})).await.is_err());
  assert_eq!(db.find_all("items").await.unwrap(), vec![row.clone()]);
  assert!(db.insert("items", json!({"id":"b"})).await.is_err());
  assert!(db
    .update("items", "a", json!({"quantity":4}))
    .await
    .is_err());
  assert!(db
    .update_many("items", None, json!({"quantity":5}))
    .await
    .is_err());
  assert!(db.delete("items", "a").await.is_err());
  assert!(db.delete_many("items", None).await.is_err());
  assert_eq!(db.find_all("items").await.unwrap(), vec![row.clone()]);
  std::fs::remove_dir(&file).unwrap();
  std::fs::rename(&backup, &file).unwrap();
  db.insert("items", json!({"id":"b"})).await.unwrap();
  db.clear_cache().await.unwrap();
  assert_eq!(
    db.find_all("items").await.unwrap(),
    vec![row, json!({"id":"b"})]
  );
}

#[tokio::test]
async fn revision_filter_has_one_winner_and_replay_cannot_overwrite_it() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  db.insert(
    "items",
    json!({"id":"a","owner":"u","revision":1,"room":"Garage"}),
  )
  .await
  .unwrap();
  let attempt = |room| {
    db.update_many(
      "items",
      Some(Filter::And(vec![
        Filter::Eq("id".into(), json!("a")),
        Filter::Eq("owner".into(), json!("u")),
        Filter::Eq("revision".into(), json!(1)),
      ])),
      json!({"revision":2,"room":room}),
    )
  };
  let (a, b) = tokio::join!(attempt("Kitchen"), attempt("Pantry"));
  let (a, b) = (a.unwrap(), b.unwrap());
  assert_eq!(a + b, 1);
  let winner = if a == 1 { "Kitchen" } else { "Pantry" };
  assert_eq!(attempt(winner).await.unwrap(), 0);
  db.clear_cache().await.unwrap();
  let row = db.find_by_id("items", "a").await.unwrap().unwrap();
  assert_eq!(row["room"], winner);
  assert_eq!(row["revision"], 2);
}

#[tokio::test]
async fn independently_opened_writers_cannot_both_win_one_revision() {
  let dir = tempfile::tempdir().unwrap();
  let first = JsonProvider::new(dir.path()).await.unwrap();
  let second = JsonProvider::new(dir.path().join(".")).await.unwrap();
  let original = json!({"id":"a","user_id":"alice","quantity":2,"revision":1});
  first.insert("items", original.clone()).await.unwrap();
  assert_eq!(second.find_all("items").await.unwrap(), vec![original]);
  let matches = |owner| {
    Some(Filter::And(vec![
      Filter::Eq("id".into(), json!("a")),
      Filter::Eq("user_id".into(), json!(owner)),
      Filter::Eq("revision".into(), json!(1)),
    ]))
  };
  let change = |qty| json!({"quantity":qty,"revision":2});
  assert_eq!(
    second
      .update_many("items", matches("bob"), change(0))
      .await
      .unwrap(),
    0
  );
  let (used, restocked) = tokio::join!(
    first.update_many("items", matches("alice"), change(1)),
    second.update_many("items", matches("alice"), change(4)),
  );
  let wins = (used.unwrap(), restocked.unwrap());
  assert!(matches!(wins, (1, 0) | (0, 1)), "{wins:?}");
  let rows = first.find_all("items").await.unwrap();
  assert_eq!(rows, second.find_all("items").await.unwrap());
  assert_eq!(rows[0]["quantity"], if wins.0 == 1 { 1 } else { 4 });
  drop(first);
  drop(second);
  let reopened = JsonProvider::new(dir.path()).await.unwrap();
  assert_eq!(
    reopened
      .update_many("items", matches("alice"), change(7))
      .await
      .unwrap(),
    0
  );
  assert_eq!(reopened.find_all("items").await.unwrap(), rows);
}

#[tokio::test]
async fn rollback_cannot_erase_another_open_writers_success() {
  let dir = tempfile::tempdir().unwrap();
  let first = JsonProvider::new(dir.path()).await.unwrap();
  let peer = JsonProvider::new(dir.path()).await.unwrap();
  let tx = first.begin_transaction().await.unwrap();
  let row = json!({"id":"a","quantity":1});
  first.clone().insert("items", row.clone()).await.unwrap();
  let event = json!({"id":"independent"});
  let other = peer.insert("events", event.clone()).await;
  first.rollback_transaction(tx).await.unwrap();
  assert!(
    matches!(other, Err(nosql_orm::error::OrmError::Transaction(_))),
    "a successful unrelated write was lost to rollback"
  );
  assert!(peer.find_all("items").await.unwrap().is_empty());
  peer.insert("events", event.clone()).await.unwrap();
  assert_eq!(first.find_all("events").await.unwrap(), vec![event]);
  let tx = peer.begin_transaction().await.unwrap();
  assert!(first.begin_transaction().await.is_err());
  peer.insert("items", row.clone()).await.unwrap();
  peer.commit_transaction(tx).await.unwrap();
  assert_eq!(first.find_all("items").await.unwrap(), vec![row]);
}

#[tokio::test]
async fn ordinary_transaction_error_rolls_back_both_collections() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","quantity":1});
  db.insert("items", row.clone()).await.unwrap();
  let result = db
    .transaction(|_| async {
      db.insert("events", json!({"id":"event-1"})).await?;
      db.patch("items", "a", json!({"quantity":4})).await?;
      db.insert("events", json!({"id":"event-1"})).await
    })
    .await;
  assert!(matches!(
    result,
    Err(nosql_orm::error::OrmError::Duplicate(_))
  ));
  assert!(!db.is_transaction_active().await.unwrap());
  assert!(db.find_all("events").await.unwrap().is_empty());
  assert_eq!(db.find_all("items").await.unwrap(), vec![row]);
}

#[tokio::test]
async fn incomplete_snapshot_refuses_rollback_without_deleting_original_collection() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","quantity":1});
  db.insert("items", row.clone()).await.unwrap();
  let tx = db.begin_transaction().await.unwrap();
  let saved = dir
    .path()
    .join(format!(".tx_backup_{}", tx.0))
    .join("items.json");
  let away = dir.path().join("withheld");
  std::fs::rename(&saved, &away).unwrap();
  assert!(db.rollback_transaction(tx.clone()).await.is_err());
  assert!(db.is_transaction_active().await.unwrap());
  db.clear_cache().await.unwrap();
  assert_eq!(db.find_all("items").await.unwrap(), vec![row]);
  std::fs::rename(away, saved).unwrap();
  db.rollback_transaction(tx).await.unwrap();
  assert!(!db.is_transaction_active().await.unwrap());
}

#[tokio::test]
async fn same_length_snapshot_damage_refuses_restore_and_allows_repair() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","quantity":1});
  db.insert("lots", row.clone()).await.unwrap();
  let tx = db.begin_transaction().await.unwrap();
  let saved = dir
    .path()
    .join(format!(".tx_backup_{}", tx.0))
    .join("lots.json");
  let original = std::fs::read_to_string(&saved).unwrap();
  let changed = original.replace('1', "9");
  assert_ne!(original, changed);
  std::fs::write(&saved, changed).unwrap();
  let event = json!({"id":"restock"});
  db.insert("events", event.clone()).await.unwrap();
  assert!(db.rollback_transaction(tx.clone()).await.is_err());
  assert!(db.is_transaction_active().await.unwrap());
  db.clear_cache().await.unwrap();
  assert_eq!(db.find_all("lots").await.unwrap(), vec![row.clone()]);
  assert_eq!(db.find_all("events").await.unwrap(), vec![event]);
  std::fs::write(saved, original).unwrap();
  db.rollback_transaction(tx).await.unwrap();
  drop(db);
  let reopened = JsonProvider::new(dir.path()).await.unwrap();
  assert_eq!(reopened.find_all("lots").await.unwrap(), vec![row]);
  assert!(reopened.find_all("events").await.unwrap().is_empty());
}

#[tokio::test]
async fn unchanged_collection_keeps_its_file_when_event_is_rolled_back() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","quantity":1});
  db.insert("items", row.clone()).await.unwrap();
  let file = dir.path().join("items.json");
  #[cfg(unix)]
  let inode = std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap());
  let tx = db.begin_transaction().await.unwrap();
  db.insert("events", json!({"id":"event-1"})).await.unwrap();
  db.rollback_transaction(tx).await.unwrap();
  assert!(!dir.path().join("events.json").exists());
  assert!(file.exists());
  #[cfg(unix)]
  assert_eq!(
    std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap()),
    inode
  );
  assert_eq!(db.find_all("items").await.unwrap(), vec![row]);
}

#[tokio::test]
async fn failed_second_write_rolls_back_event_then_retry_commits_once() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let row = json!({"id":"a","revision":1,"room":"Garage"});
  let event = json!({"id":"request-1","record":"a","from":"Garage","to":"Kitchen"});
  let change = json!({"room":"Kitchen","revision":2});
  db.insert("items", row.clone()).await.unwrap();
  let file = dir.path().join("items.json");
  let backup = dir.path().join("held");
  let result = db
    .transaction(|_| async {
      db.insert("events", event.clone()).await?;
      // Fail the second rename. Restore access before returning the error
      // so rollback exercises the same unchanged-file path as a failed flush.
      std::fs::rename(&file, &backup).unwrap();
      std::fs::create_dir(&file).unwrap();
      let failed = db.patch("items", "a", change.clone()).await;
      std::fs::remove_dir(&file).unwrap();
      std::fs::rename(&backup, &file).unwrap();
      failed
    })
    .await;
  assert!(matches!(result, Err(nosql_orm::error::OrmError::Io(_))));
  assert!(db.find_all("events").await.unwrap().is_empty());
  assert_eq!(db.find_all("items").await.unwrap(), vec![row]);
  let retry = || {
    db.transaction(|_| async {
      db.insert("events", event.clone()).await?;
      db.patch("items", "a", change.clone()).await
    })
  };
  let winner = retry().await.unwrap();
  assert_eq!(winner["revision"], 2);
  assert!(matches!(
    retry().await,
    Err(nosql_orm::error::OrmError::Duplicate(_))
  ));
  drop(db);
  let reopened = JsonProvider::new(dir.path()).await.unwrap();
  assert_eq!(reopened.find_all("items").await.unwrap(), vec![winner]);
  assert_eq!(reopened.find_all("events").await.unwrap(), vec![event]);
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_collection_leaves_no_partial_snapshot() {
  use std::os::unix::fs::PermissionsExt;
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let file = dir.path().join("lots.json");
  db.insert("lots", json!({"id":"a"})).await.unwrap();
  let perms = file.metadata().unwrap().permissions();
  std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
  // A privileged test process can still read the file.
  if std::fs::File::open(&file).is_err() {
    assert!(db.begin_transaction().await.is_err());
    assert!(!db.is_transaction_active().await.unwrap());
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e| e
      .unwrap()
      .file_name()
      .to_string_lossy()
      .starts_with(".tx_backup_")));
  }
  std::fs::set_permissions(file, perms).unwrap();
  let tx = db.begin_transaction().await.unwrap();
  db.rollback_transaction(tx).await.unwrap();
}

#[tokio::test]
async fn invalid_later_target_keeps_stock_and_history_together_until_retry() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let lot = json!({"id":"a","quantity":1});
  let event = json!({"id":"move","quantity":2});
  db.insert("lots", lot.clone()).await.unwrap();
  db.insert("zones", json!({"id":"pantry"})).await.unwrap();
  let tx = db.begin_transaction().await.unwrap();
  db.patch("lots", "a", json!({"quantity":2})).await.unwrap();
  db.insert("events", event.clone()).await.unwrap();

  // The invalid target sorts after lots, so a one-file-at-a-time check
  // would restore the old quantity but leave its new event on disk.
  let blocked = dir.path().join("zones.json");
  std::fs::remove_file(&blocked).unwrap();
  std::fs::create_dir(&blocked).unwrap();
  assert!(db.rollback_transaction(tx.clone()).await.is_err());
  assert!(db.is_transaction_active().await.unwrap());
  db.clear_cache().await.unwrap();
  assert_eq!(db.find_all("lots").await.unwrap()[0]["quantity"], 2);
  assert_eq!(db.find_all("events").await.unwrap(), vec![event]);

  std::fs::remove_dir(&blocked).unwrap();
  db.rollback_transaction(tx).await.unwrap();
  drop(db);
  let reopened = JsonProvider::new(dir.path()).await.unwrap();
  assert_eq!(reopened.find_all("lots").await.unwrap(), vec![lot]);
  assert!(reopened.find_all("events").await.unwrap().is_empty());
  assert_eq!(reopened.find_all("zones").await.unwrap()[0]["id"], "pantry");
}

#[tokio::test]
async fn conditional_json_replacement_rejects_stale_and_missing_rows() {
  let dir = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  let backend: &dyn nosql_orm::provider::StorageBackend = &db;
  let before = db
    .insert("items", json!({"id":"a","name":"A","note":null}))
    .await
    .unwrap();
  let sibling = db
    .insert("items", json!({"id":"b","name":"A"}))
    .await
    .unwrap();
  for (expected, replacement) in [
    (json!({"id":"a","name":"A"}), json!({"name":"B"})),
    (sibling.clone(), json!({"name":"B"})),
    (before.clone(), json!({"id":"b"})),
    (before.clone(), json!(null)),
    (before.clone(), json!({"$inc":{"qty":1}})),
  ] {
    assert!(backend
      .update_if_unchanged("items", "a", &expected, replacement)
      .await
      .is_err());
  }
  let saved = backend
    .update_if_unchanged("items", "a", &before, json!({"name":"B"}))
    .await
    .unwrap();
  assert_eq!(saved, json!({"id":"a","name":"B"}));
  assert!(backend
    .update_if_unchanged("items", "a", &before, saved.clone())
    .await
    .is_err());
  db.clear_cache().await.unwrap();
  assert_eq!(
    db.find_by_id("items", "a").await.unwrap(),
    Some(saved.clone())
  );
  assert!(db.delete("items", "a").await.unwrap());
  assert!(backend
    .update_if_unchanged("items", "a", &saved, before)
    .await
    .is_err());
  assert_eq!(db.find_all("items").await.unwrap(), vec![sibling]);
}

#[tokio::test]
async fn conditional_json_writers_have_one_winner_and_can_retry_after_refresh() {
  let dir = tempfile::tempdir().unwrap();
  let a = JsonProvider::new(dir.path()).await.unwrap();
  let b = JsonProvider::new(dir.path()).await.unwrap();
  let before = a.insert("items", json!({"id":"a","qty":1})).await.unwrap();
  let (left, right) = tokio::join!(
    a.update_if_unchanged("items", "a", &before, json!({"qty":2})),
    b.update_if_unchanged("items", "a", &before, json!({"qty":3}))
  );
  assert_ne!(left.is_ok(), right.is_ok());
  let winner = left.or(right).unwrap();
  let fresh = b.find_by_id("items", "a").await.unwrap().unwrap();
  assert_eq!(fresh, winner);
  let saved = b
    .update_if_unchanged("items", "a", &fresh, json!({"id":"a","qty":4}))
    .await
    .unwrap();
  a.clear_cache().await.unwrap();
  assert_eq!(a.find_by_id("items", "a").await.unwrap(), Some(saved));
}

#[tokio::test]
async fn conditional_json_update_requires_exclusive_root_and_unique_identity() {
  use nosql_orm::providers::json::{JsonProviderConfig, RootLockMode};
  let dir = tempfile::tempdir().unwrap();
  let file = dir.path().join("items.json");
  let before = json!({"id":"a","name":"A"});
  let replacement = json!({"name":"B"});
  let single = json!([before]).to_string();
  std::fs::write(&file, &single).unwrap();
  let unlocked = JsonProvider::with_config(
    JsonProviderConfig::new(dir.path()).with_root_lock(RootLockMode::None),
  )
  .await
  .unwrap();
  assert!(unlocked
    .update_if_unchanged("items", "a", &before, replacement.clone())
    .await
    .is_err());
  drop(unlocked);
  assert_eq!(std::fs::read_to_string(&file).unwrap(), single);
  let duplicates = json!([before,{"id":"a","name":"Other"}]).to_string();
  std::fs::write(&file, &duplicates).unwrap();
  let db = JsonProvider::new(dir.path()).await.unwrap();
  assert!(db
    .update_if_unchanged("items", "a", &before, replacement)
    .await
    .is_err());
  assert_eq!(std::fs::read_to_string(file).unwrap(), duplicates);
}
