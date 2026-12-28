use super::*;
use tempfile::tempdir;

// A tempdir path is UTF-8 on every platform this crate runs on; a path that
// is not is reported as an error instead of panicking the test thread.
async fn connect_temp(db_path: &std::path::Path) -> OrmResult<SqliteProvider> {
  let path = db_path.to_str().ok_or_else(|| {
    OrmError::InvalidInput(format!(
      "tempdir path is not valid UTF-8: {}",
      db_path.display()
    ))
  })?;
  SqliteProvider::connect(path).await
}

async fn make_table(provider: &SqliteProvider, columns: &[(&str, &str)]) -> OrmResult<()> {
  let columns = columns
    .iter()
    .map(|(name, kind)| format!("{} {}", name, kind))
    .collect::<Vec<_>>()
    .join(", ");
  let sql = format!("CREATE TABLE users ({})", columns);
  provider.execute_raw(&sql, Vec::new()).await?;
  Ok(())
}

#[tokio::test]
async fn sqlite_insert_find_by_id() -> OrmResult<()> {
  let temp = tempdir()?;
  let db_path = temp.path().join("test.db");
  let provider = connect_temp(&db_path).await?;
  make_table(
    &provider,
    &[("id", "TEXT"), ("name", "TEXT"), ("email", "TEXT")],
  )
  .await?;

  let doc = serde_json::json!({
    "id": "test-id-1",
    "name": "Alice",
    "email": "alice@example.com"
  });
  let inserted = provider.insert("users", doc.clone()).await?;
  assert_eq!(inserted["id"], "test-id-1");
  assert_eq!(inserted["name"], "Alice");

  let found = provider
    .find_by_id("users", "test-id-1")
    .await?
    .ok_or_else(|| OrmError::NotFound("inserted row test-id-1 is missing".to_string()))?;
  assert_eq!(found["name"], "Alice");

  Ok(())
}

#[tokio::test]
async fn sqlite_insert_delete() -> OrmResult<()> {
  let temp = tempdir()?;
  let db_path = temp.path().join("test.db");
  let provider = connect_temp(&db_path).await?;
  make_table(&provider, &[("id", "TEXT"), ("name", "TEXT")]).await?;

  let doc = serde_json::json!({"id": "delete-me", "name": "Bob"});
  provider.insert("users", doc).await?;

  let found_before = provider.find_by_id("users", "delete-me").await?;
  assert!(found_before.is_some());

  provider.delete("users", "delete-me").await?;

  let found_after = provider.find_by_id("users", "delete-me").await?;
  assert!(found_after.is_none());

  Ok(())
}

#[tokio::test]
async fn sqlite_update() -> OrmResult<()> {
  let temp = tempdir()?;
  let db_path = temp.path().join("test.db");
  let provider = connect_temp(&db_path).await?;
  make_table(
    &provider,
    &[("id", "TEXT"), ("name", "TEXT"), ("age", "INTEGER")],
  )
  .await?;

  let doc = serde_json::json!({"id": "update-me", "name": "Charlie", "age": 30});
  provider.insert("users", doc).await?;

  let updated = provider
    .update(
      "users",
      "update-me",
      serde_json::json!({"name": "Charles", "age": 31}),
    )
    .await?;
  assert_eq!(updated["name"], "Charles");
  assert_eq!(updated["age"], 31);

  let found = provider
    .find_by_id("users", "update-me")
    .await?
    .ok_or_else(|| OrmError::NotFound("updated row update-me is missing".to_string()))?;
  assert_eq!(found["name"], "Charles");

  Ok(())
}

#[tokio::test]
async fn sqlite_find_many_pages_and_sorts() -> OrmResult<()> {
  let temp = tempdir()?;
  let db_path = temp.path().join("test.db");
  let provider = connect_temp(&db_path).await?;
  make_table(&provider, &[("id", "TEXT"), ("name", "TEXT")]).await?;

  for (id, name) in [("a", "Ann"), ("b", "Bob"), ("c", "Cid")] {
    provider
      .insert("users", serde_json::json!({"id": id, "name": name}))
      .await?;
  }

  let all = provider
    .find_many("users", None, Some(0), Some(10), None, true)
    .await?;
  assert_eq!(all.len(), 3);

  let page = provider
    .find_many("users", None, Some(0), Some(2), None, true)
    .await?;
  assert_eq!(page.len(), 2);

  let sorted = provider
    .find_many("users", None, Some(0), Some(10), Some("name"), false)
    .await?;
  assert_eq!(sorted[0]["name"], "Cid");

  let counted = provider.count("users", None).await?;
  assert_eq!(counted, 3);

  Ok(())
}

#[tokio::test]
async fn sqlite_list_collections_counts_the_rows() -> OrmResult<()> {
  let temp = tempdir()?;
  let db_path = temp.path().join("test.db");
  let provider = connect_temp(&db_path).await?;
  make_table(&provider, &[("id", "TEXT"), ("name", "TEXT")]).await?;
  provider
    .insert("users", serde_json::json!({"id": "u1", "name": "Ann"}))
    .await?;

  let collections = provider.list_collections().await?;
  let users = collections
    .iter()
    .find(|c| c.name == "users")
    .expect("the users table is listed");
  assert_eq!(users.document_count, 1);

  Ok(())
}

#[tokio::test]
async fn sqlite_probe_never_creates_or_changes_files() -> Result<(), Box<dyn std::error::Error>> {
  use crate::providers::backend::{connect_backend_for_test, BackendKind};
  let root = tempdir()?;
  let path = root.path().join("absent/db.sqlite");
  let url = format!("sqlite://{}", path.display());
  assert!(connect_backend_for_test(BackendKind::Sqlite, &url)
    .await
    .is_err());
  assert!(!root.path().join("absent").exists());

  let db = connect_temp(&path).await?;
  make_table(&db, &[("id", "INTEGER")]).await?;
  drop(db);
  let before = std::fs::read(&path)?;
  let probe = connect_backend_for_test(BackendKind::Sqlite, &url).await?;
  assert!(probe.health().await?.healthy);
  assert!(probe
    .execute_raw("DROP TABLE users", Vec::new())
    .await
    .is_err());
  drop(probe);
  assert_eq!(std::fs::read(&path)?, before);
  std::fs::write(&path, b"not a database")?;
  assert!(connect_backend_for_test(BackendKind::Sqlite, &url)
    .await
    .is_err());
  Ok(())
}

#[tokio::test]
async fn sqlite_generated_id_respects_primary_key_type() -> OrmResult<()> {
  let db = SqliteProvider::connect(":memory:").await?;
  make_table(
    &db,
    &[("id", "INTEGER PRIMARY KEY"), ("name", "TEXT UNIQUE")],
  )
  .await?;
  for (doc, id) in [
    (serde_json::json!({"name":"first"}), 1),
    (serde_json::json!({"id":null,"name":"second"}), 2),
    (serde_json::json!({"id":17,"name":"manual"}), 17),
  ] {
    let saved = db.insert("users", doc.clone()).await?;
    assert_eq!(saved["id"], id);
    assert_eq!(saved["name"], doc["name"]);
  }
  assert!(db
    .insert("users", serde_json::json!({"name":"first"}))
    .await
    .is_err());
  db.execute_raw("CREATE TABLE notes (id TEXT PRIMARY KEY)", vec![])
    .await?;
  let saved = db.insert("notes", serde_json::json!({})).await?;
  assert!(saved["id"]
    .as_str()
    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()));
  Ok(())
}
