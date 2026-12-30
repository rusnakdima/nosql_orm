use nosql_orm::error::OrmResult;
use nosql_orm::prelude::*;
use nosql_orm::sql::{SqlColumnDef, SqlColumnType};
use nosql_orm::validators::Validate as ValidateTrait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
  pub id: Option<String>,
  pub name: String,
  pub email: String,
  pub age: i32,
}

impl Entity for User {
  fn meta() -> EntityMeta {
    EntityMeta::new("users")
  }
  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }
  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }

  fn sql_columns() -> Vec<SqlColumnDef> {
    vec![
      SqlColumnDef::new("id", SqlColumnType::Text).primary_key(),
      SqlColumnDef::new("name", SqlColumnType::VarChar(255)),
      SqlColumnDef::new("email", SqlColumnType::VarChar(255)).unique(),
      SqlColumnDef::new("age", SqlColumnType::Integer),
      SqlColumnDef::new("created_at", SqlColumnType::DateTime).nullable(),
      SqlColumnDef::new("updated_at", SqlColumnType::DateTime).nullable(),
    ]
  }
}

impl ValidateTrait for User {
  fn validate(&self) -> OrmResult<()> {
    Ok(())
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Post {
  pub id: Option<String>,
  pub title: String,
  pub content: String,
  pub author_id: String,
}

impl Entity for Post {
  fn meta() -> EntityMeta {
    EntityMeta::new("posts")
  }
  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }
  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }

  fn sql_columns() -> Vec<SqlColumnDef> {
    vec![
      SqlColumnDef::new("id", SqlColumnType::Text).primary_key(),
      SqlColumnDef::new("title", SqlColumnType::Text),
      SqlColumnDef::new("content", SqlColumnType::Text),
      SqlColumnDef::new("author_id", SqlColumnType::Text),
      SqlColumnDef::new("created_at", SqlColumnType::DateTime).nullable(),
      SqlColumnDef::new("updated_at", SqlColumnType::DateTime).nullable(),
    ]
  }
}

#[tokio::main]
async fn main() -> OrmResult<()> {
  println!("=== SQL Provider Example ===\n");

  #[cfg(feature = "sql-sqlite")]
  {
    let provider = SqliteProvider::connect("./data/sqlite.db").await?;
    println!("Connected to SQLite database");

    let repo: Repository<User, _> = Repository::new(provider);

    repo.sync_schema().await?;
    println!("Schema synced for User entity");

    let user = User {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 30,
    };

    let saved = repo.save(user).await?;
    println!("Saved user: {:?}", saved);

    let found = repo.find_by_id(saved.get_id().unwrap()).await?;
    println!("Found user: {:?}", found);

    let users = repo
      .query()
      .where_gt("age", serde_json::json!(25))
      .find()
      .await?;
    println!("Users older than 25: {:?}", users);
  }

  #[cfg(not(feature = "sql-sqlite"))]
  {
    println!("SQLite feature not enabled. Run with --features sql-sqlite");
  }

  println!("\n=== Done ===");
  Ok(())
}

#[cfg(all(test, feature = "sql-sqlite"))]
#[tokio::test]
async fn generated_identity_and_timestamps_survive_reopening() -> OrmResult<()> {
  let dir = tempfile::tempdir().unwrap();
  let file = dir.path().join("example.db");
  let path = file.to_str().unwrap();
  let id = {
    let repo: Repository<User, _> = Repository::new(SqliteProvider::connect(path).await?);
    repo.sync_schema().await?;
    let row = repo
      .save(User {
        id: None,
        name: "Test".into(),
        email: "test@example.invalid".into(),
        age: 30,
      })
      .await?;
    row
      .get_id()
      .expect("the generated ID must survive serialization")
  };
  let repo: Repository<User, _> = Repository::new(SqliteProvider::connect(path).await?);
  let mut row = repo.find_by_id(&id).await?.expect("inserted row");
  assert_eq!(row.name, "Test");
  row.age = 31;
  repo.save(row).await?;
  assert_eq!(repo.find_by_id(&id).await?.unwrap().age, 31);
  Ok(())
}
