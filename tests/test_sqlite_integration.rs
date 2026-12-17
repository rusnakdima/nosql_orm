#[cfg(test)]
mod sqlite_integration_tests {
  use nosql_orm::prelude::*;
  use nosql_orm::providers::sql::SqliteProvider;
  use nosql_orm::relations::WithRelations;
  use nosql_orm::soft_delete::SoftDeletable;
  use nosql_orm::sql::{SqlColumnDef, SqlColumnType};
  use nosql_orm::validators::Validate;
  use serde::{Deserialize, Serialize};
  use std::fs;

  /// The database a test writes to.
  ///
  /// The tests run in parallel, so each one gets a database of its own: a
  /// shared file would have one test's table be another's, and one test's
  /// records be the other's.
  fn get_db_path() -> String {
    if let Ok(path) = std::env::var("SQLITE_DB_PATH") {
      return path;
    }
    let test = std::thread::current()
      .name()
      .unwrap_or("test")
      .replace("::", "_");
    format!("/tmp/test_nosql_orm_{test}.db")
  }

  #[derive(Debug, Clone, Serialize, Deserialize)]
  pub struct TestNote {
    pub id: Option<String>,
    pub title: String,
    pub content: String,
    pub priority: Option<i32>,
    pub completed: bool,
    pub tags: Option<Vec<String>>,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
  }

  impl Entity for TestNote {
    fn meta() -> EntityMeta {
      EntityMeta::new("test_notes")
    }
    fn get_id(&self) -> Option<String> {
      self.id.clone()
    }
    fn set_id(&mut self, id: String) {
      self.id = Some(id);
    }
    fn boolean_fields() -> Vec<&'static str> {
      vec!["completed"]
    }
    fn sql_columns() -> Vec<SqlColumnDef> {
      vec![
        SqlColumnDef::new("id", SqlColumnType::Text).primary_key(),
        SqlColumnDef::new("title", SqlColumnType::Text),
        SqlColumnDef::new("content", SqlColumnType::Text),
        SqlColumnDef::new("priority", SqlColumnType::Integer).nullable(),
        SqlColumnDef::new("completed", SqlColumnType::Boolean),
        SqlColumnDef::new("tags", SqlColumnType::Json).nullable(),
        SqlColumnDef::new("created_at", SqlColumnType::DateTime).nullable(),
        SqlColumnDef::new("updated_at", SqlColumnType::DateTime).nullable(),
      ]
    }
  }

  impl WithRelations for TestNote {
    fn relations() -> Vec<nosql_orm::relations::RelationDef> {
      vec![]
    }
  }

  impl Validate for TestNote {
    fn validate(&self) -> OrmResult<()> {
      Ok(())
    }
  }

  impl Timestamps for TestNote {
    fn created_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
      self.created_at
    }
    fn updated_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
      self.updated_at
    }
    fn set_created_at(&mut self, t: chrono::DateTime<chrono::Utc>) {
      self.created_at = Some(t);
    }
    fn set_updated_at(&mut self, t: chrono::DateTime<chrono::Utc>) {
      self.updated_at = Some(t);
    }
    fn apply_timestamps_for_insert(&mut self) {
      let now = chrono::Utc::now();
      if self.created_at.is_none() {
        self.created_at = Some(now);
      }
      if self.updated_at.is_none() {
        self.updated_at = Some(now);
      }
    }
    fn apply_timestamps_for_update(&mut self) {
      self.updated_at = Some(chrono::Utc::now());
    }
  }

  impl SoftDeletable for TestNote {
    fn deleted_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
      None
    }
    fn set_deleted_at(&mut self, _t: Option<chrono::DateTime<chrono::Utc>>) {}
  }

  impl TestNote {
    pub fn new(title: &str, content: &str, priority: Option<i32>) -> Self {
      Self {
        id: None,
        title: title.to_string(),
        content: content.to_string(),
        priority,
        completed: false,
        tags: None,
        created_at: None,
        updated_at: None,
      }
    }
  }

  async fn setup_repo(db_path: &str) -> OrmResult<Repository<TestNote, SqliteProvider>> {
    let _ = fs::remove_file(db_path);

    let provider = SqliteProvider::connect(db_path).await?;
    AdminCommands::execute_raw(
      &provider,
      "CREATE TABLE test_notes (id TEXT PRIMARY KEY, title TEXT, content TEXT, priority INTEGER, completed INTEGER, tags TEXT, created_at TEXT, updated_at TEXT)",
      vec![],
    )
    .await?;
    let repo: Repository<TestNote, _> = Repository::new(provider);
    Ok(repo)
  }

  async fn cleanup_notes(repo: &Repository<TestNote, SqliteProvider>) -> OrmResult<()> {
    let all = repo.find_all().await?;
    for note in all {
      if let Some(id) = note.id.clone() {
        let _ = repo.delete(&id).await;
      }
    }
    Ok(())
  }

  #[tokio::test]
  async fn test_connection_and_health_check() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let provider = repo.provider();
    let healthy = provider.health_check().await?;
    assert!(healthy);

    let version = provider.get_server_version().await?;
    assert!(!version.is_empty());

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_insert() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let note = TestNote::new("Test Note", "Hello World", Some(1));
    let saved = repo.save(note).await?;
    assert!(saved.id.is_some());
    assert_eq!(saved.title, "Test Note");

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_find_by_id() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let note = TestNote::new("Find Test", "Finding by ID", Some(2));
    let saved = repo.save(note).await?;

    if let Some(id) = saved.id {
      let found = repo.find_by_id(&id).await?;
      assert!(found.is_some());
      assert_eq!(found.unwrap().content, "Finding by ID");
    }

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_update() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let note = TestNote::new("Original Title", "Original Content", Some(1));
    let saved = repo.save(note).await?;

    let mut updated = saved.clone();
    updated.title = "Updated Title".to_string();
    updated.completed = true;
    let result = repo.save(updated).await?;

    assert_eq!(result.title, "Updated Title");
    assert!(result.completed);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_delete() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let note = TestNote::new("To Delete", "Will be deleted", Some(1));
    let saved = repo.save(note).await?;

    if let Some(id) = saved.id {
      let deleted = repo.delete(&id).await?;
      assert!(deleted);

      let found = repo.find_by_id(&id).await?;
      assert!(found.is_none());
    }

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_batch_operations() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    let notes = vec![
      TestNote::new("Note1", "Content1", Some(1)),
      TestNote::new("Note2", "Content2", Some(2)),
      TestNote::new("Note3", "Content3", Some(3)),
    ];

    let count = repo.insert_many(notes).await?;
    assert_eq!(count, 3);

    let total = repo.count().await?;
    assert!(total >= 3);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_query_by_priority() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    for i in 1..=5 {
      let note = TestNote::new(
        &format!("Note{}", i),
        &format!("Content{}", i),
        Some(i as i32),
      );
      repo.save(note).await?;
    }

    let count = repo.count().await?;
    assert_eq!(count, 5);

    let results = repo
      .query()
      .filter(Filter::Gt("priority".to_string(), serde_json::json!(2)))
      .find()
      .await?;
    assert_eq!(results.len(), 3);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_transaction_commit() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;
    let provider = repo.provider().clone();

    let tx = provider.begin_transaction().await?;
    let note1 = TestNote::new("TxNote1", "TxContent1", Some(1));
    let note2 = TestNote::new("TxNote2", "TxContent2", Some(2));
    repo.save(note1).await?;
    repo.save(note2).await?;
    provider.commit_transaction(tx).await?;

    let all = repo.find_all().await?;
    let tx_notes: Vec<_> = all
      .into_iter()
      .filter(|n| n.title.starts_with("Tx"))
      .collect();
    assert_eq!(tx_notes.len(), 2);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_transaction_rollback() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;
    let provider = repo.provider().clone();

    let tx = provider.begin_transaction().await?;
    let note1 = TestNote::new("RbNote1", "RbContent1", Some(1));
    let note2 = TestNote::new("RbNote2", "RbContent2", Some(2));
    repo.save(note1).await?;
    repo.save(note2).await?;
    provider.rollback_transaction(tx).await?;

    let all = repo.find_all().await?;
    let rb_notes: Vec<_> = all
      .into_iter()
      .filter(|n| n.title.starts_with("Rb"))
      .collect();
    assert_eq!(rb_notes.len(), 0);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_update_many() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    for i in 1..=3 {
      let note = TestNote::new(
        &format!("UMNote{}", i),
        &format!("UMContent{}", i),
        Some(i as i32),
      );
      repo.save(note).await?;
    }

    let updated = repo
      .update_many(
        Some(Filter::Gt("priority".to_string(), serde_json::json!(1))),
        serde_json::json!({"completed": true}),
      )
      .await?;
    assert_eq!(updated, 2);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_delete_many() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;

    for i in 1..=3 {
      let note = TestNote::new(
        &format!("DMNote{}", i),
        &format!("DMContent{}", i),
        Some(i as i32),
      );
      repo.save(note).await?;
    }

    let deleted = repo
      .delete_many(Some(Filter::Eq(
        "priority".to_string(),
        serde_json::json!(2),
      )))
      .await?;
    assert_eq!(deleted, 1);

    let remaining = repo.count().await?;
    assert_eq!(remaining, 2);

    cleanup_notes(&repo).await?;

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_execute_raw_binds_parameters_and_reports_affected_rows() -> OrmResult<()> {
    let db_path = get_db_path();
    let repo = setup_repo(&db_path).await?;
    let provider = repo.provider();

    for (id, title, priority) in [("raw-1", "Raw One", 1), ("raw-2", "Raw Two", 3)] {
      let inserted = AdminCommands::execute_raw(
        provider,
        "INSERT INTO test_notes (id, title, content, priority, completed) VALUES (?1, ?2, ?3, ?4, 0)",
        vec![
          serde_json::json!(id),
          serde_json::json!(title),
          serde_json::json!("bound content"),
          serde_json::json!(priority),
        ],
      )
      .await?;
      assert_eq!(inserted.affected_rows, 1);
      assert!(inserted.columns.is_empty());
      assert!(inserted.rows.is_empty());
    }

    let selected = AdminCommands::execute_raw(
      provider,
      "SELECT id, title, priority FROM test_notes WHERE title = ?1",
      vec![serde_json::json!("Raw Two")],
    )
    .await?;
    assert_eq!(selected.columns, vec!["id", "title", "priority"]);
    assert_eq!(selected.rows.len(), 1);
    assert_eq!(selected.rows[0][0], serde_json::json!("raw-2"));
    assert_eq!(selected.rows[0][1], serde_json::json!("Raw Two"));
    assert_eq!(selected.rows[0][2], serde_json::json!(3));

    let updated = AdminCommands::execute_raw(
      provider,
      "UPDATE test_notes SET completed = 1 WHERE priority >= ?1",
      vec![serde_json::json!(1)],
    )
    .await?;
    assert_eq!(updated.affected_rows, 2);

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_sync_schema_creates_the_table_or_reports_not_supported() -> OrmResult<()> {
    let db_path = get_db_path();
    let _ = fs::remove_file(&db_path);

    let provider = SqliteProvider::connect(&db_path).await?;
    let repo: Repository<TestNote, _> = Repository::new(provider);

    match repo.sync_schema().await {
      Ok(()) => {
        assert_eq!(repo.count().await?, 0);
        let saved = repo
          .save(TestNote::new("Synced", "Created by sync_schema", Some(1)))
          .await?;
        assert!(saved.id.is_some());
        assert_eq!(repo.count().await?, 1);
      }
      Err(OrmError::NotSupported(message)) => {
        assert!(!message.is_empty());
        assert!(repo.count().await.is_err());
      }
      Err(other) => return Err(other),
    }

    let _ = fs::remove_file(&db_path);

    Ok(())
  }

  #[tokio::test]
  async fn test_schema_manager_administers_through_a_provider() -> OrmResult<()> {
    use nosql_orm::schema::{PrefixConfig, Schema, SchemaManager};

    let db_path = format!("{}.schema", get_db_path());
    let _ = fs::remove_file(&db_path);
    let provider = SqliteProvider::connect(&db_path).await?;

    // `new()` has no provider: it maps names but cannot create anything.
    let names_only = SchemaManager::new();
    assert_eq!(names_only.full_table_name("managed"), "managed");

    let manager = SchemaManager::with_provider(provider.clone())
      .with_prefix_config(PrefixConfig::new().env_prefix("test_"));

    manager.create_collection(&Schema::new("managed")).await?;
    let table = manager.full_table_name("managed");
    assert_eq!(table, "test_managed");
    let found = AdminCommands::execute_raw(
      &provider,
      "SELECT name FROM sqlite_master WHERE type='table' AND name = ?",
      vec![serde_json::json!(table)],
    )
    .await?;
    assert_eq!(found.rows.len(), 1);

    manager.drop_collection("managed").await?;
    let found = AdminCommands::execute_raw(
      &provider,
      "SELECT name FROM sqlite_master WHERE type='table' AND name = ?",
      vec![serde_json::json!(table)],
    )
    .await?;
    assert!(found.rows.is_empty());

    let _ = fs::remove_file(&db_path);
    Ok(())
  }

  #[tokio::test]
  async fn test_unnamed_sql_indexes_do_not_collide() -> OrmResult<()> {
    use nosql_orm::nosql_index::NosqlIndex;

    let db_path = format!("{}.idx", get_db_path());
    let _ = fs::remove_file(&db_path);
    let provider = SqliteProvider::connect(&db_path).await?;
    AdminCommands::execute_raw(
      &provider,
      "CREATE TABLE idx_probe (id TEXT PRIMARY KEY, a TEXT, b TEXT)",
      vec![],
    )
    .await?;

    // Two unnamed indexes on different columns must both exist; a fixed
    // idx_default name makes the second CREATE INDEX fail.
    Storage::create_index(&provider, "idx_probe", &NosqlIndex::single("a", 1)).await?;
    Storage::create_index(&provider, "idx_probe", &NosqlIndex::single("b", 1)).await?;

    let indexes = Storage::list_indexes(&provider, "idx_probe").await?;
    assert!(indexes.iter().any(|i| i.fields.contains(&"a".to_string())));
    assert!(indexes.iter().any(|i| i.fields.contains(&"b".to_string())));

    let _ = fs::remove_file(&db_path);
    Ok(())
  }

  #[tokio::test]
  async fn test_sql_writes_bind_values_as_parameters() -> OrmResult<()> {
    use nosql_orm::provider::Storage;

    let db_path = format!("{}.bound", get_db_path());
    let _ = fs::remove_file(&db_path);
    let provider = SqliteProvider::connect(&db_path).await?;
    AdminCommands::execute_raw(
      &provider,
      "CREATE TABLE payloads (id TEXT PRIMARY KEY, note TEXT, meta TEXT, tags TEXT)",
      vec![],
    )
    .await?;

    // A value that is also SQL, a quote, a backslash and non-scalar values.
    let doc = serde_json::json!({
      "id": "p-1",
      "note": "it's a \\ backslash; DROP TABLE payloads; --",
      "meta": {"nested": {"k": "v"}, "n": 1},
      "tags": ["a", "b'c"],
    });
    Storage::insert(&provider, "payloads", doc.clone()).await?;

    let read = Storage::find_by_id(&provider, "payloads", "p-1")
      .await?
      .unwrap();
    assert_eq!(read["note"], doc["note"]);
    // Objects and arrays are stored as JSON text on SQL backends; the text
    // must be valid JSON for the original value, never a corrupt literal.
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(read["meta"].as_str().unwrap()).unwrap(),
      doc["meta"]
    );
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(read["tags"].as_str().unwrap()).unwrap(),
      doc["tags"]
    );
    // The payload was data, not SQL: the table still exists.
    assert_eq!(Storage::count(&provider, "payloads", None).await?, 1);

    // update and patch bind their SET values too.
    Storage::update(
      &provider,
      "payloads",
      "p-1",
      serde_json::json!({"id": "p-1", "note": "updated 'quoted' \\ value"}),
    )
    .await?;
    let read = Storage::find_by_id(&provider, "payloads", "p-1")
      .await?
      .unwrap();
    assert_eq!(read["note"], "updated 'quoted' \\ value");

    Storage::patch(
      &provider,
      "payloads",
      "p-1",
      serde_json::json!({"meta": {"patched": true}}),
    )
    .await?;
    let read = Storage::find_by_id(&provider, "payloads", "p-1")
      .await?
      .unwrap();
    assert_eq!(
      serde_json::from_str::<serde_json::Value>(read["meta"].as_str().unwrap()).unwrap(),
      serde_json::json!({"patched": true})
    );

    let _ = fs::remove_file(&db_path);
    Ok(())
  }
}
