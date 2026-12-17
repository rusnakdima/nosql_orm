// Cascade wiring: `Restrict` relations block a delete, a restore cascades to
// the rows a soft-delete cascade marked, and the cascade visited set keys by
// (collection, id) so the same id in two collections is two entities.

use chrono::{DateTime, Utc};
use nosql_orm::cascade::helpers::{cascade_key, insert_cascade_id, CascadeEntityRef};
use nosql_orm::entity::{Entity, EntityMeta};
use nosql_orm::error::OrmResult;
use nosql_orm::providers::json::JsonProvider;
use nosql_orm::relations::registry::{clear_relation_registry, register_collection_relations};
use nosql_orm::relations::{RelationDef, WithRelations};
use nosql_orm::repository::Repository;
use nosql_orm::soft_delete::SoftDeletable;
use nosql_orm::sql::types::SqlOnDelete;
use nosql_orm::validators::Validate;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::OnceLock;
use tokio::sync::{Mutex, MutexGuard};

async fn registry_lock() -> MutexGuard<'static, ()> {
  static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
  LOCK.get_or_init(|| Mutex::new(())).lock().await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Parent {
  id: Option<String>,
  name: String,
  #[serde(default)]
  deleted_at: Option<DateTime<Utc>>,
}

impl Entity for Parent {
  fn meta() -> EntityMeta {
    EntityMeta::new("parents")
  }
  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }
  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }
  fn is_soft_deletable() -> bool {
    true
  }
}

impl WithRelations for Parent {
  fn relations() -> Vec<RelationDef> {
    vec![
      RelationDef::one_to_many("children", "children", "parent_id")
        .on_delete(SqlOnDelete::Restrict)
        .cascade_soft_delete(true),
    ]
  }
}

impl SoftDeletable for Parent {
  fn deleted_at(&self) -> Option<DateTime<Utc>> {
    self.deleted_at
  }
  fn set_deleted_at(&mut self, deleted_at: Option<DateTime<Utc>>) {
    self.deleted_at = deleted_at;
  }
}

impl Validate for Parent {
  fn validate(&self) -> OrmResult<()> {
    Ok(())
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Child {
  id: Option<String>,
  parent_id: String,
  #[serde(default)]
  deleted_at: Option<DateTime<Utc>>,
}

impl Entity for Child {
  fn meta() -> EntityMeta {
    EntityMeta::new("children")
  }
  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }
  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }
  fn is_soft_deletable() -> bool {
    true
  }
}

impl WithRelations for Child {
  fn relations() -> Vec<RelationDef> {
    vec![RelationDef::many_to_one("parent", "parents", "parent_id")]
  }
}

impl SoftDeletable for Child {
  fn deleted_at(&self) -> Option<DateTime<Utc>> {
    self.deleted_at
  }
  fn set_deleted_at(&mut self, deleted_at: Option<DateTime<Utc>>) {
    self.deleted_at = deleted_at;
  }
}

impl Validate for Child {
  fn validate(&self) -> OrmResult<()> {
    Ok(())
  }
}

async fn repos() -> (
  Repository<Parent, JsonProvider>,
  Repository<Child, JsonProvider>,
  tempfile::TempDir,
) {
  let dir = tempfile::TempDir::new().unwrap();
  let provider = JsonProvider::new(dir.path()).await.unwrap();
  (
    Repository::new(provider.clone()),
    Repository::new(provider),
    dir,
  )
}

#[tokio::test]
async fn restrict_relation_blocks_delete_until_the_children_are_gone() {
  let (parents, children, _dir) = repos().await;
  let parent = parents
    .insert(Parent {
      id: Some("p1".to_string()),
      name: "Parent".to_string(),
      deleted_at: None,
    })
    .await
    .unwrap();
  children
    .insert(Child {
      id: Some("c1".to_string()),
      parent_id: "p1".to_string(),
      deleted_at: None,
    })
    .await
    .unwrap();

  let error = parents.delete("p1").await.unwrap_err();
  assert!(matches!(
    error,
    nosql_orm::error::OrmError::CascadeRestricted { .. }
  ));
  // Nothing was removed.
  assert!(parents.find_by_id("p1").await.unwrap().is_some());

  children.delete("c1").await.unwrap();
  assert!(parents.delete("p1").await.unwrap());
  assert!(parents
    .find_by_id(&parent.id.clone().unwrap())
    .await
    .unwrap()
    .is_none());
}

#[tokio::test]
async fn restore_cascades_to_the_rows_soft_delete_marked() {
  let _guard = registry_lock().await;
  clear_relation_registry();
  register_collection_relations("children", Child::relations());

  let (parents, children, _dir) = repos().await;
  parents
    .insert(Parent {
      id: Some("p1".to_string()),
      name: "Parent".to_string(),
      deleted_at: None,
    })
    .await
    .unwrap();
  children
    .insert(Child {
      id: Some("c1".to_string()),
      parent_id: "p1".to_string(),
      deleted_at: None,
    })
    .await
    .unwrap();

  parents.soft_delete("p1").await.unwrap();
  assert!(children
    .find_by_id("c1")
    .await
    .unwrap()
    .unwrap()
    .deleted_at
    .is_some());

  parents.restore("p1").await.unwrap();
  assert!(parents
    .find_by_id("p1")
    .await
    .unwrap()
    .unwrap()
    .deleted_at
    .is_none());
  assert!(
    children
      .find_by_id("c1")
      .await
      .unwrap()
      .unwrap()
      .deleted_at
      .is_none(),
    "restoring the parent restores the cascaded child"
  );
}

#[test]
fn cascade_bookkeeping_keys_by_collection_and_id() {
  assert_ne!(
    cascade_key("collection-a", "same"),
    cascade_key("collection-b", "same")
  );

  let mut visited = HashSet::new();
  let mut queue: Vec<CascadeEntityRef> = Vec::new();
  insert_cascade_id(&mut visited, &mut queue, "same", "collection-a");
  insert_cascade_id(&mut visited, &mut queue, "same", "collection-b");
  // The same id in a second collection is not "already processed".
  assert_eq!(queue.len(), 2);
  // A repeat of the same pair is.
  insert_cascade_id(&mut visited, &mut queue, "same", "collection-a");
  assert_eq!(queue.len(), 2);
}
