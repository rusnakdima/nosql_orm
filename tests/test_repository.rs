use nosql_orm::entity::{Entity, EntityMeta};
use nosql_orm::error::{OrmError, OrmResult};
use nosql_orm::providers::json::JsonProvider;
use nosql_orm::relations::WithRelations;
use nosql_orm::repository::Repository;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestUser {
  pub id: Option<String>,
  pub name: String,
  pub email: String,
  pub age: u32,
}

impl Entity for TestUser {
  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }

  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }

  fn meta() -> EntityMeta {
    EntityMeta::new("users")
  }

  fn is_soft_deletable() -> bool {
    false
  }
}

impl WithRelations for TestUser {}

async fn create_test_repo() -> (Repository<TestUser, JsonProvider>, tempfile::TempDir) {
  let temp_dir = tempfile::TempDir::new().unwrap();
  let provider = JsonProvider::new(temp_dir.path()).await.unwrap();
  let repo = Repository::new(provider);
  (repo, temp_dir)
}

#[tokio::test]
async fn test_repository_find_by_id() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  let found = repo.find_by_id(&user.id.clone().unwrap()).await.unwrap();
  assert!(found.is_some());
  assert_eq!(found.unwrap().name, "Alice");
}

#[tokio::test]
async fn test_repository_find_by_id_not_found() {
  let (repo, _temp_dir) = create_test_repo().await;

  let found = repo.find_by_id("nonexistent").await.unwrap();
  assert!(found.is_none());
}

#[tokio::test]
async fn test_repository_get_by_id() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  let found = repo.get_by_id(&user.id.clone().unwrap()).await.unwrap();
  assert_eq!(found.name, "Alice");
}

#[tokio::test]
async fn test_repository_get_by_id_not_found() {
  let (repo, _temp_dir) = create_test_repo().await;

  let result = repo.get_by_id("nonexistent").await;
  assert!(result.is_err());
  assert!(matches!(result.unwrap_err(), OrmError::NotFound(_)));
}

#[tokio::test]
async fn test_repository_insert() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  assert!(user.id.is_some());
  assert_eq!(user.name, "Alice");
}

#[tokio::test]
async fn test_repository_insert_with_id() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: Some("custom-id".to_string()),
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  assert_eq!(user.id, Some("custom-id".to_string()));
}

#[tokio::test]
async fn test_repository_update() {
  let (repo, _temp_dir) = create_test_repo().await;

  let mut user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  user.age = 26;
  let updated = repo.update(user).await.unwrap();
  assert_eq!(updated.age, 26);

  let found = repo
    .find_by_id(&updated.id.unwrap())
    .await
    .unwrap()
    .unwrap();
  assert_eq!(found.age, 26);
}

#[tokio::test]
async fn test_repository_update_without_id() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = TestUser {
    id: None,
    name: "Alice".to_string(),
    email: "alice@example.com".to_string(),
    age: 25,
  };

  let result = repo.update(user).await;
  assert!(result.is_err());
}

#[tokio::test]
async fn test_repository_save_insert() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = TestUser {
    id: None,
    name: "Alice".to_string(),
    email: "alice@example.com".to_string(),
    age: 25,
  };

  let saved = repo.save(user).await.unwrap();
  assert!(saved.id.is_some());
}

#[tokio::test]
async fn test_repository_save_update() {
  let (repo, _temp_dir) = create_test_repo().await;

  let mut user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  user.age = 30;
  let saved = repo.save(user).await.unwrap();
  assert_eq!(saved.age, 30);
}

#[tokio::test]
async fn test_repository_find_all() {
  let (repo, _temp_dir) = create_test_repo().await;

  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  repo
    .insert(TestUser {
      id: None,
      name: "Bob".to_string(),
      email: "bob@example.com".to_string(),
      age: 30,
    })
    .await
    .unwrap();

  let all = repo.find_all().await.unwrap();
  assert_eq!(all.len(), 2);
}

#[tokio::test]
async fn test_repository_find_all_empty() {
  let (repo, _temp_dir) = create_test_repo().await;

  let all = repo.find_all().await.unwrap();
  assert!(all.is_empty());
}

#[tokio::test]
async fn test_repository_count() {
  let (repo, _temp_dir) = create_test_repo().await;

  assert_eq!(repo.count().await.unwrap(), 0);

  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  repo
    .insert(TestUser {
      id: None,
      name: "Bob".to_string(),
      email: "bob@example.com".to_string(),
      age: 30,
    })
    .await
    .unwrap();

  assert_eq!(repo.count().await.unwrap(), 2);
}

#[tokio::test]
async fn test_repository_exists() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  let id = user.id.unwrap();
  assert!(repo.exists(&id).await.unwrap());
  assert!(!repo.exists("nonexistent").await.unwrap());
}

#[tokio::test]
async fn test_repository_delete() {
  let (repo, _temp_dir) = create_test_repo().await;

  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  let id = user.id.unwrap();
  let deleted = repo.delete(&id).await.unwrap();
  assert!(deleted);

  let found = repo.find_by_id(&id).await.unwrap();
  assert!(found.is_none());
}

#[tokio::test]
async fn test_repository_delete_not_found() {
  let (repo, _temp_dir) = create_test_repo().await;

  let result = repo.delete("nonexistent").await.unwrap();
  // Deleting a missing id is not an error, it simply reports that nothing was removed.
  assert!(!result);
}

#[tokio::test]
async fn test_repository_delete_by_filter() {
  let (repo, _temp_dir) = create_test_repo().await;

  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  repo
    .insert(TestUser {
      id: None,
      name: "Bob".to_string(),
      email: "bob@example.com".to_string(),
      age: 30,
    })
    .await
    .unwrap();

  let filter = nosql_orm::query::Filter::Eq("name".to_string(), serde_json::json!("Alice"));
  let deleted = repo.delete_many(Some(filter)).await.unwrap();
  assert_eq!(deleted, 1);

  let remaining = repo.find_all().await.unwrap();
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].name, "Bob");
}

#[tokio::test]
async fn test_repository_find_many() {
  let (repo, _temp_dir) = create_test_repo().await;

  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  repo
    .insert(TestUser {
      id: None,
      name: "Bob".to_string(),
      email: "bob@example.com".to_string(),
      age: 30,
    })
    .await
    .unwrap();

  let filter = nosql_orm::query::Filter::Eq("age".to_string(), serde_json::json!(25));
  let results = repo.query().filter(filter).find().await.unwrap();
  assert_eq!(results.len(), 1);
  assert_eq!(results[0].name, "Alice");
}

#[tokio::test]
async fn test_repository_find_many_with_skip_limit() {
  let (repo, _temp_dir) = create_test_repo().await;

  for i in 0..10 {
    repo
      .insert(TestUser {
        id: None,
        name: format!("User{}", i),
        email: format!("user{}@example.com", i),
        age: 20 + i as u32,
      })
      .await
      .unwrap();
  }

  let results = repo.query().find().await.unwrap();
  assert_eq!(results.len(), 10);

  let results = repo.query().skip(5).limit(3).find().await.unwrap();
  assert_eq!(results.len(), 3);
}

#[tokio::test]
async fn test_repository_find_many_with_projection() {
  let (repo, _temp_dir) = create_test_repo().await;

  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  let projection = nosql_orm::query::Projection::select(&["name"]);
  let doc = serde_json::json!({
    "id": "doc-1",
    "name": "Alice",
    "email": "alice@example.com",
    "age": 25
  });
  let projected = projection.apply(&doc);
  assert_eq!(
    projected.get("name").and_then(|v| v.as_str()),
    Some("Alice")
  );
  assert!(projected.get("email").is_none());
  assert!(projected.get("age").is_none());
  assert!(projected.get("id").is_none());

  let results = repo.query().select(&["name"]).find().await.unwrap();
  assert_eq!(results.len(), 1);
  assert_eq!(results[0].name, "Alice");
  assert_eq!(results[0].age, 25);

  // The projection applies to the raw path, where no entity
  // deserialization needs the dropped fields.
  let raw = repo.query().select(&["name"]).find_raw().await.unwrap();
  assert_eq!(raw.len(), 1);
  assert_eq!(raw[0].get("name").and_then(|v| v.as_str()), Some("Alice"));
  assert!(raw[0].get("email").is_none());
  assert!(raw[0].get("age").is_none());
}

#[tokio::test]
async fn test_cursor_pagination_over_a_numeric_sort_field() {
  use nosql_orm::query::OrderBy;

  let (repo, _temp_dir) = create_test_repo().await;
  for age in 0..25u32 {
    repo
      .insert(TestUser {
        id: Some(format!("u{:02}", age)),
        name: format!("user-{}", age),
        email: format!("user{}@example.com", age),
        age,
      })
      .await
      .unwrap();
  }

  // Sorted by a numeric field that is not the id: string comparison would
  // break the continuation ("10" < "9").
  let mut cursor = None;
  let mut seen = Vec::new();
  let mut pages = 0;
  loop {
    let page = repo
      .query()
      .order_by(OrderBy::asc("age"))
      .limit(10)
      .find_with_cursor(cursor)
      .await
      .unwrap();
    pages += 1;
    assert!(page.data.len() <= 10);
    seen.extend(page.data.iter().map(|u| u.age));
    if !page.has_more {
      assert!(page.next_cursor.is_none() || page.data.is_empty());
      break;
    }
    assert!(
      page.next_cursor.is_some(),
      "has_more requires a next cursor"
    );
    cursor = page.next_cursor;
    assert!(pages < 10, "pagination does not terminate");
  }

  assert_eq!(pages, 3);
  assert_eq!(seen, (0..25).collect::<Vec<_>>());
}

#[tokio::test]
async fn test_repository_id_generator_is_configurable() {
  use nosql_orm::id::{AutoIncrementStrategy, IdGenerator};

  let (repo, _temp_dir) = create_test_repo().await;
  // The default is UUID v4; an app can plug its own strategy in.
  let repo = repo.with_id_generator(IdGenerator::new(AutoIncrementStrategy::new()));

  let first = repo
    .insert(TestUser {
      id: None,
      name: "First".to_string(),
      email: "first@example.com".to_string(),
      age: 1,
    })
    .await
    .unwrap();
  let second = repo
    .insert(TestUser {
      id: None,
      name: "Second".to_string(),
      email: "second@example.com".to_string(),
      age: 2,
    })
    .await
    .unwrap();

  assert_eq!(first.id.as_deref(), Some("1"));
  assert_eq!(second.id.as_deref(), Some("2"));
}

#[tokio::test]
async fn test_relation_repository_does_not_require_soft_deletable() {
  let (repo, _temp_dir) = create_test_repo().await;
  repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();

  // TestUser is WithRelations but not SoftDeletable: relation loading must
  // not require the soft-delete trait.
  let relation_repo =
    nosql_orm::repository::RelationRepository::<TestUser, _>::new(repo.provider().clone());
  let all = relation_repo.find_all_with_relations(&[]).await.unwrap();
  assert_eq!(all.len(), 1);
}

#[tokio::test]
async fn test_repository_new() {
  let temp_dir = tempfile::TempDir::new().unwrap();
  let provider = JsonProvider::new(temp_dir.path()).await.unwrap();
  let repo = Repository::<TestUser, _>::new(provider);
  let count = repo.count().await.unwrap();
  assert_eq!(count, 0);
}

#[tokio::test]
async fn test_repository_with_timeout() {
  let temp_dir = tempfile::TempDir::new().unwrap();
  let provider = JsonProvider::new(temp_dir.path()).await.unwrap();
  let repo = Repository::<TestUser, _>::new(provider).with_timeout(5000);
  let count = repo.count().await.unwrap();
  assert_eq!(count, 0);
}

use nosql_orm::validators::Validate;

impl Validate for TestUser {
  fn validate(&self) -> OrmResult<()> {
    if self.name.is_empty() {
      return Err(OrmError::Validation("Name cannot be empty".to_string()));
    }
    Ok(())
  }
}

#[tokio::test]
async fn test_delete_with_cascade_removes_related_rows() {
  use nosql_orm::cascade::CascadeSpec;
  use nosql_orm::provider::Storage;

  let (repo, _temp_dir) = create_test_repo().await;
  let user = repo
    .insert(TestUser {
      id: None,
      name: "Alice".to_string(),
      email: "alice@example.com".to_string(),
      age: 25,
    })
    .await
    .unwrap();
  let id = user.id.clone().unwrap();

  for post in ["p1", "p2"] {
    repo
      .provider()
      .insert("posts", serde_json::json!({ "id": post, "author_id": id }))
      .await
      .unwrap();
  }
  repo
    .provider()
    .insert(
      "posts",
      serde_json::json!({ "id": "p3", "author_id": "someone-else" }),
    )
    .await
    .unwrap();

  let cascade = CascadeSpec::parse(&serde_json::json!([
    { "collection": "posts", "field": "author_id" }
  ]))
  .unwrap();

  assert!(repo.delete_with_cascade(&id, &cascade).await.unwrap());
  assert!(repo.find_by_id(&id).await.unwrap().is_none());

  let remaining = repo.provider().find_all("posts").await.unwrap();
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0]["id"], serde_json::json!("p3"));
}

#[tokio::test]
async fn test_delete_with_cascade_leaves_related_rows_when_parent_is_missing() {
  use nosql_orm::cascade::CascadeSpec;
  use nosql_orm::provider::Storage;

  let (repo, _temp_dir) = create_test_repo().await;
  repo
    .provider()
    .insert(
      "posts",
      serde_json::json!({ "id": "p1", "author_id": "ghost" }),
    )
    .await
    .unwrap();

  let cascade =
    CascadeSpec::parse(&serde_json::json!([{ "collection": "posts", "field": "author_id" }]))
      .unwrap();

  assert!(!repo.delete_with_cascade("ghost", &cascade).await.unwrap());
  assert_eq!(repo.provider().count("posts", None).await.unwrap(), 1);
}
