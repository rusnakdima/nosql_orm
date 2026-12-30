#![cfg(all(feature = "json", unix))]
use nosql_orm::prelude::Storage;
use nosql_orm::providers::JsonProvider;
use serde_json::json;
use std::fs;

#[tokio::test]
async fn single_edit_after_batch_preserves_private_records_and_refuses_read_only_files() {
  use std::os::unix::fs::PermissionsExt;
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  db.edit_batch(&["lots"], |rows| {
    rows
      .get_mut("lots")
      .unwrap()
      .push(json!({"id":"tea","quantity":3}));
    Ok(())
  })
  .await
  .unwrap();
  let lot = root.path().join("lots.json");
  db.patch("lots", "tea", json!({"quantity":2}))
    .await
    .unwrap();
  assert_eq!(
    fs::metadata(&lot).unwrap().permissions().mode() & 0o777,
    0o600
  );
  fs::set_permissions(&lot, fs::Permissions::from_mode(0o400)).unwrap();
  assert!(db
    .patch("lots", "tea", json!({"quantity":1}))
    .await
    .is_err());
  assert_eq!(db.find_all("lots").await.unwrap()[0]["quantity"], 2);
  drop(db);
  let reopened = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(reopened.find_all("lots").await.unwrap()[0]["quantity"], 2);
  assert!(fs::metadata(&lot).unwrap().permissions().readonly());
}

#[tokio::test]
async fn ordinary_write_must_wait_for_interrupted_batch_recovery() {
  use nosql_orm::prelude::TransactionControl;
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  let lot = json!({"id":"tea","quantity":3});
  db.insert("lots", lot.clone()).await.unwrap();
  // Model a failed restore that left a valid undo journal on an open store.
  let undo = root.path().join(".orm-undo-v1");
  fs::create_dir(&undo).unwrap();
  fs::write(undo.join("manifest"), br#"{"lots":true,"events":false}"#).unwrap();
  fs::copy(root.path().join("lots.json"), undo.join("lots.json")).unwrap();
  fs::write(root.path().join("events.json"), br#"[{"id":"partial"}]"#).unwrap();
  let retry = db.patch("lots", "tea", json!({"quantity":2})).await;
  assert!(
    retry.is_err(),
    "reopening would silently undo a successful write"
  );
  assert!(db.begin_transaction().await.is_err());
  assert!(db.find_all("events").await.is_err());
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_all("lots").await.unwrap(), vec![lot]);
  assert!(db.find_all("events").await.unwrap().is_empty());
  db.patch("lots", "tea", json!({"quantity":2}))
    .await
    .unwrap();
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_all("lots").await.unwrap()[0]["quantity"], 2);
}

#[tokio::test]
async fn blocked_batch_does_not_publish_and_retry_preserves_both() {
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  db.insert("a", json!({"id":"one","value":1})).await.unwrap();
  db.find_all("b").await.unwrap();
  let run = || {
    db.edit_batch(&["a", "b"], |rows| {
      rows.get_mut("a").unwrap()[0]["value"] = json!(2);
      rows.get_mut("b").unwrap().push(json!({"id":"event"}));
      Ok(())
    })
  };
  let path = root.path().join("b.json");
  fs::create_dir(&path).unwrap();
  assert!(run().await.is_err());
  assert_eq!(db.find_all("a").await.unwrap()[0]["value"], 1);
  fs::remove_dir(&path).unwrap();
  run().await.unwrap();
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_all("a").await.unwrap()[0]["value"], 2);
  assert_eq!(db.find_all("b").await.unwrap().len(), 1);
}

#[tokio::test]
async fn open_reverts_interrupted_install_before_loading_records() {
  let root = tempfile::tempdir().unwrap();
  let pending = root.path().join(".orm-undo-v1");
  fs::create_dir(&pending).unwrap();
  fs::write(pending.join("manifest"), br#"{"a":true,"b":false}"#).unwrap();
  fs::write(pending.join("a.json"), br#"[{"id":"one","value":1}]"#).unwrap();
  fs::write(root.path().join("a.json"), br#"[{"id":"one","value":2}]"#).unwrap();
  fs::write(root.path().join("b.json"), br#"[{"id":"event"}]"#).unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_all("a").await.unwrap()[0]["value"], 1);
  assert!(db.find_all("b").await.unwrap().is_empty());
  assert!(!pending.exists());
}

#[tokio::test]
async fn duplicate_ids_and_unrequested_writes_leave_no_partial_change() {
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  let row = json!({"id":"one","value":1});
  db.insert("a", row.clone()).await.unwrap();
  let duplicate = db
    .edit_batch(&["a", "b"], |rows| {
      rows.get_mut("a").unwrap().push(row.clone());
      rows.get_mut("b").unwrap().push(json!({"id":"event"}));
      Ok(())
    })
    .await;
  assert!(duplicate.is_err());
  assert!(db
    .edit_batch(&["a"], |rows| {
      rows.get_mut("a").unwrap().clear();
      rows.insert("other".into(), vec![]);
      Ok(())
    })
    .await
    .is_err());
  assert_eq!(db.find_all("a").await.unwrap(), vec![row]);
  assert!(db.find_all("b").await.unwrap().is_empty());
  assert!(!root.path().join("other.json").exists());
}

#[tokio::test]
async fn batch_keeps_private_lot_permissions_and_protects_new_history() {
  use std::os::unix::fs::PermissionsExt;
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  db.insert("lots", json!({"id":"one","quantity":1}))
    .await
    .unwrap();
  let lot = root.path().join("lots.json");
  fs::set_permissions(&lot, fs::Permissions::from_mode(0o600)).unwrap();
  db.edit_batch(&["lots", "events"], |rows| {
    rows.get_mut("lots").unwrap()[0]["quantity"] = json!(2);
    rows.get_mut("events").unwrap().push(json!({"id":"change"}));
    Ok(())
  })
  .await
  .unwrap();
  for path in [lot, root.path().join("events.json")] {
    assert_eq!(
      fs::metadata(path).unwrap().permissions().mode() & 0o777,
      0o600
    );
  }
}

#[tokio::test]
async fn read_only_history_blocks_the_entire_stock_change() {
  use std::os::unix::fs::PermissionsExt;
  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  db.insert("lots", json!({"id":"one","quantity":1}))
    .await
    .unwrap();
  db.insert("events", json!({"id":"first"})).await.unwrap();
  let history = root.path().join("events.json");
  fs::set_permissions(&history, fs::Permissions::from_mode(0o400)).unwrap();
  let result = db
    .edit_batch(&["lots", "events"], |rows| {
      rows.get_mut("lots").unwrap()[0]["quantity"] = json!(2);
      rows.get_mut("events").unwrap().push(json!({"id":"second"}));
      Ok(())
    })
    .await;
  assert!(result.is_err());
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_all("lots").await.unwrap()[0]["quantity"], 1);
  assert_eq!(db.find_all("events").await.unwrap().len(), 1);
  assert!(fs::metadata(history).unwrap().permissions().readonly());
}
