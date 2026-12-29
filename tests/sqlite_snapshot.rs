#![cfg(feature = "sql-sqlite")]
use nosql_orm::provider::StorageBackend;
use nosql_orm::providers::sql::{SqlExecutor, SqliteProvider};
use serde_json::json;

#[tokio::test]
async fn stale_sqlite_edits_cannot_overwrite_a_second_writer() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("fruit.sqlite");
  let first = SqliteProvider::connect(path.to_str().unwrap())
    .await
    .unwrap();
  let other = SqliteProvider::connect(path.to_str().unwrap())
    .await
    .unwrap();
  first
    .execute(
      "CREATE TABLE fruit (id INTEGER, name TEXT COLLATE NOCASE, qty INTEGER, note TEXT)",
      vec![],
    )
    .await
    .unwrap();
  first
    .execute("INSERT INTO fruit VALUES (1,'Apple',3,NULL)", vec![])
    .await
    .unwrap();
  let before = json!({"id":1,"name":"Apple","qty":3,"note":null});
  let save = || first.update_if_unchanged("fruit", "1", &before, json!({"name":"Pear","qty":3}));
  other
    .execute("UPDATE fruit SET qty=7", vec![])
    .await
    .unwrap();
  assert!(save().await.is_err());
  assert_eq!(
    first.find_by_id("fruit", "1").await.unwrap().unwrap()["qty"],
    7
  );
  other
    .execute("UPDATE fruit SET qty=3,name='APPLE'", vec![])
    .await
    .unwrap();
  assert!(save().await.is_err());
  other
    .execute("UPDATE fruit SET name='Apple'", vec![])
    .await
    .unwrap();
  assert_eq!(save().await.unwrap()["name"], "Pear");
  other
    .execute("INSERT INTO fruit VALUES (1,'Apple',3,NULL)", vec![])
    .await
    .unwrap();
  assert!(save().await.is_err());
  other.execute("DELETE FROM fruit", vec![]).await.unwrap();
  assert!(save().await.is_err());
}

#[tokio::test]
async fn guard_through_the_dynamic_sqlite_connector() {
  use nosql_orm::providers::backend::{connect_backend_in_database, BackendKind};
  let db = connect_backend_in_database(BackendKind::Sqlite, ":memory:", "")
    .await
    .unwrap();
  db.execute_raw("CREATE TABLE fruit (id INTEGER, name TEXT)", vec![])
    .await
    .unwrap();
  let row = db
    .insert("fruit", json!({"id":1,"name":"Apple"}))
    .await
    .unwrap();
  let new = db
    .update_if_unchanged("fruit", "1", &row, json!({"id":1,"name":"Pear"}))
    .await
    .unwrap();
  assert_eq!(new["name"], "Pear");
}

#[tokio::test]
async fn stale_delete_does_not_remove_changed_or_ambiguous_rows() {
  use nosql_orm::providers::backend::{connect_backend_in_database, BackendKind};
  let dir = tempfile::tempdir().unwrap();
  let file = dir.path().join("fruit.sqlite");
  let path = file.to_str().unwrap();
  let db = connect_backend_in_database(BackendKind::Sqlite, path, "")
    .await
    .unwrap();
  let other = SqliteProvider::connect(path).await.unwrap();
  other
    .execute(
      "CREATE TABLE fruit(id INTEGER, name TEXT COLLATE NOCASE, note TEXT)",
      vec![],
    )
    .await
    .unwrap();
  let row = db
    .insert("fruit", json!({"id":1,"name":"Apple","note":null}))
    .await
    .unwrap();
  other
    .execute("UPDATE fruit SET name='APPLE'", vec![])
    .await
    .unwrap();
  assert!(!db.delete_if_unchanged("fruit", "1", &row).await.unwrap());
  let fresh = db.find_by_id("fruit", "1").await.unwrap().unwrap();
  assert_eq!(fresh["name"], "APPLE");
  assert!(!db
    .delete_if_unchanged("fruit", "1", &json!({"id":1}))
    .await
    .unwrap());
  assert!(db.delete_if_unchanged("fruit", "2", &fresh).await.is_err());
  other
    .execute("INSERT INTO fruit VALUES(1,'Other',NULL)", vec![])
    .await
    .unwrap();
  assert!(!db.delete_if_unchanged("fruit", "1", &fresh).await.unwrap());
  assert_eq!(db.count("fruit", None).await.unwrap(), 2);
  other
    .execute("DELETE FROM fruit WHERE name='Other'", vec![])
    .await
    .unwrap();
  assert!(db.delete_if_unchanged("fruit", "1", &fresh).await.unwrap());
  assert!(!db.delete_if_unchanged("fruit", "1", &fresh).await.unwrap());
  assert_eq!(db.count("fruit", None).await.unwrap(), 0);
}
