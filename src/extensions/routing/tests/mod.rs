// Tests for multi-database routing: per-collection routing, the read path,
// mirroring and mirror failure handling.

use super::{MirrorPolicy, RoutingConfig, RoutingStorage};
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{IndexInfo, Storage};
use crate::providers::json::JsonProvider;
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::{json, Value};
use tempfile::tempdir;

// One backend type with two behaviors, so a test can register a working
// backend and an unavailable one in the same router.
#[derive(Clone)]
enum TestBackend {
  Json(JsonProvider),
  Broken,
}

fn broken() -> OrmError {
  OrmError::Provider("mirror unavailable".to_string())
}

#[async_trait]
impl Storage for TestBackend {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    match self {
      Self::Json(provider) => provider.insert(collection, doc).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    match self {
      Self::Json(provider) => provider.find_by_id(collection, id).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    match self {
      Self::Json(provider) => {
        provider
          .find_many(collection, filter, skip, limit, sort_by, sort_asc)
          .await
      }
      Self::Broken => Err(broken()),
    }
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    match self {
      Self::Json(provider) => provider.update(collection, id, doc).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    match self {
      Self::Json(provider) => provider.patch(collection, id, patch).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    match self {
      Self::Json(provider) => provider.delete(collection, id).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    match self {
      Self::Json(provider) => provider.delete_many(collection, filter).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    match self {
      Self::Json(provider) => provider.update_many(collection, filter, updates).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    match self {
      Self::Json(provider) => provider.count(collection, filter).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    match self {
      Self::Json(provider) => provider.create_index(collection, index).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    match self {
      Self::Json(provider) => provider.drop_index(collection, index_name).await,
      Self::Broken => Err(broken()),
    }
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    match self {
      Self::Json(provider) => provider.list_indexes(collection).await,
      Self::Broken => Err(broken()),
    }
  }
}

async fn json_backend(dir: &tempfile::TempDir) -> TestBackend {
  TestBackend::Json(JsonProvider::new(dir.path()).await.expect("json provider"))
}

fn json_of<'a>(router: &'a RoutingStorage<TestBackend>, name: &str) -> &'a JsonProvider {
  match router.backend(name) {
    Some(TestBackend::Json(provider)) => provider,
    _ => panic!("expected a JSON backend named '{name}'"),
  }
}

async fn route_to_two_json_backends(
  config: RoutingConfig,
) -> (
  RoutingStorage<TestBackend>,
  tempfile::TempDir,
  tempfile::TempDir,
) {
  let primary_dir = tempdir().expect("primary tempdir");
  let secondary_dir = tempdir().expect("secondary tempdir");
  let router = RoutingStorage::new(
    vec![
      ("primary".to_string(), json_backend(&primary_dir).await),
      ("secondary".to_string(), json_backend(&secondary_dir).await),
    ],
    config,
  )
  .expect("router");
  (router, primary_dir, secondary_dir)
}

#[tokio::test]
async fn routes_each_collection_to_its_backend_with_a_default_fallback() {
  let (router, _primary_dir, _secondary_dir) = route_to_two_json_backends(
    RoutingConfig::new()
      .with_default_target("primary")
      .route("tasks", "secondary"),
  )
  .await;

  router
    .insert("tasks", json!({"id": "t1", "title": "routed"}))
    .await
    .expect("insert tasks");
  router
    .insert("notes", json!({"id": "n1", "title": "default"}))
    .await
    .expect("insert notes");

  assert!(json_of(&router, "secondary")
    .find_by_id("tasks", "t1")
    .await
    .expect("read secondary")
    .is_some());
  assert!(json_of(&router, "primary")
    .find_by_id("tasks", "t1")
    .await
    .expect("read primary")
    .is_none());
  assert!(json_of(&router, "primary")
    .find_by_id("notes", "n1")
    .await
    .expect("read primary")
    .is_some());
  assert_eq!(router.routed_target("tasks"), Some("secondary"));
  assert_eq!(router.routed_target("notes"), Some("primary"));
}

#[tokio::test]
async fn reads_go_to_the_routed_backend_only() {
  let (router, _primary_dir, _secondary_dir) =
    route_to_two_json_backends(RoutingConfig::new().with_default_target("primary")).await;

  // A document that exists only on a non-routed backend must stay invisible:
  // no implicit fallback between backends.
  json_of(&router, "secondary")
    .insert("notes", json!({"id": "n1", "title": "orphan"}))
    .await
    .expect("seed secondary");

  assert!(router
    .find_by_id("notes", "n1")
    .await
    .expect("read")
    .is_none());
  assert!(router
    .find_many("notes", None, None, None, None, true)
    .await
    .expect("find_many")
    .is_empty());
  assert_eq!(router.count("notes", None).await.expect("count"), 0);
}

#[tokio::test]
async fn mirrors_receive_inserts_updates_and_deletes() {
  let (router, _primary_dir, _secondary_dir) = route_to_two_json_backends(
    RoutingConfig::new()
      .with_default_target("primary")
      .mirror("secondary"),
  )
  .await;

  router
    .insert("tasks", json!({"id": "t1", "title": "first"}))
    .await
    .expect("insert");
  assert_eq!(
    json_of(&router, "secondary")
      .find_by_id("tasks", "t1")
      .await
      .expect("read mirror"),
    Some(json!({"id": "t1", "title": "first"}))
  );

  router
    .update("tasks", "t1", json!({"id": "t1", "title": "second"}))
    .await
    .expect("update");
  assert_eq!(
    json_of(&router, "secondary")
      .find_by_id("tasks", "t1")
      .await
      .expect("read mirror")
      .expect("mirror doc")["title"],
    json!("second")
  );

  router
    .patch("tasks", "t1", json!({"title": "third"}))
    .await
    .expect("patch");
  assert_eq!(
    json_of(&router, "secondary")
      .find_by_id("tasks", "t1")
      .await
      .expect("read mirror")
      .expect("mirror doc")["title"],
    json!("third")
  );

  router.delete("tasks", "t1").await.expect("delete");
  assert!(json_of(&router, "secondary")
    .find_by_id("tasks", "t1")
    .await
    .expect("read mirror")
    .is_none());
}

#[tokio::test]
async fn a_mirror_that_drifted_is_healed_by_the_next_write() {
  let (router, _primary_dir, _secondary_dir) = route_to_two_json_backends(
    RoutingConfig::new()
      .with_default_target("primary")
      .mirror("secondary"),
  )
  .await;

  // The mirror already holds the id with stale content.
  json_of(&router, "secondary")
    .insert("tasks", json!({"id": "t1", "title": "stale"}))
    .await
    .expect("seed mirror");

  router
    .insert("tasks", json!({"id": "t1", "title": "fresh"}))
    .await
    .expect("insert");
  assert_eq!(
    json_of(&router, "secondary")
      .find_by_id("tasks", "t1")
      .await
      .expect("read mirror")
      .expect("mirror doc")["title"],
    json!("fresh")
  );
}

#[tokio::test]
async fn strict_mirror_failure_is_reported_after_the_primary_write() {
  let primary_dir = tempdir().expect("primary tempdir");
  let router = RoutingStorage::with_policy(
    vec![
      ("primary".to_string(), json_backend(&primary_dir).await),
      ("mirror".to_string(), TestBackend::Broken),
    ],
    RoutingConfig::new()
      .with_default_target("primary")
      .mirror("mirror"),
    MirrorPolicy::Strict,
  )
  .expect("router");

  let error = router
    .insert("tasks", json!({"id": "t1"}))
    .await
    .expect_err("strict mirror failure must surface");
  assert!(matches!(error, OrmError::Provider(_)), "{error}");
  // Documented non-atomicity: the primary write is kept.
  assert!(json_of(&router, "primary")
    .find_by_id("tasks", "t1")
    .await
    .expect("read primary")
    .is_some());
}

#[tokio::test]
async fn best_effort_mirror_failure_keeps_the_write() {
  let primary_dir = tempdir().expect("primary tempdir");
  let router = RoutingStorage::new(
    vec![
      ("primary".to_string(), json_backend(&primary_dir).await),
      ("mirror".to_string(), TestBackend::Broken),
    ],
    RoutingConfig::new()
      .with_default_target("primary")
      .mirror("mirror"),
  )
  .expect("router");

  let stored = router
    .insert("tasks", json!({"id": "t1"}))
    .await
    .expect("best-effort mirror failure does not fail the write");
  assert_eq!(stored["id"], json!("t1"));
  assert_eq!(router.mirror_policy(), MirrorPolicy::BestEffort);
  assert!(json_of(&router, "primary")
    .find_by_id("tasks", "t1")
    .await
    .expect("read primary")
    .is_some());
}

#[tokio::test]
async fn bulk_writes_are_mirrored() {
  let (router, _primary_dir, _secondary_dir) = route_to_two_json_backends(
    RoutingConfig::new()
      .with_default_target("primary")
      .mirror("secondary"),
  )
  .await;

  router
    .insert("tasks", json!({"id": "t1", "done": false}))
    .await
    .expect("insert t1");
  router
    .insert("tasks", json!({"id": "t2", "done": false}))
    .await
    .expect("insert t2");

  let updated = router
    .update_many("tasks", None, json!({"done": true}))
    .await
    .expect("update_many");
  assert_eq!(updated, 2);
  assert_eq!(
    json_of(&router, "secondary")
      .count("tasks", None)
      .await
      .expect("count mirror"),
    2
  );

  let removed = router
    .delete_many("tasks", None)
    .await
    .expect("delete_many");
  assert_eq!(removed, 2);
  assert_eq!(
    json_of(&router, "secondary")
      .count("tasks", None)
      .await
      .expect("count mirror"),
    0
  );
}

#[tokio::test]
async fn an_unrouted_collection_without_a_default_is_an_error() {
  let (router, _primary_dir, _secondary_dir) =
    route_to_two_json_backends(RoutingConfig::new().route("tasks", "primary")).await;

  let error = router
    .find_many("notes", None, None, None, None, true)
    .await
    .expect_err("no route and no default");
  assert!(matches!(error, OrmError::Validation(_)), "{error}");
}

#[tokio::test]
async fn unknown_configured_backends_are_rejected_at_construction() {
  let dir = tempdir().expect("tempdir");
  let error = RoutingStorage::new(
    vec![("primary".to_string(), json_backend(&dir).await)],
    RoutingConfig::new().route("tasks", "missing"),
  )
  .err()
  .expect("unknown backend");
  assert!(error.to_string().contains("missing"), "{error}");
}

#[tokio::test]
async fn duplicate_or_empty_backend_names_are_rejected() {
  let first = tempdir().expect("tempdir");
  let second = tempdir().expect("tempdir");
  let duplicate = RoutingStorage::new(
    vec![
      ("same".to_string(), json_backend(&first).await),
      ("same".to_string(), json_backend(&second).await),
    ],
    RoutingConfig::new().with_default_target("same"),
  )
  .err()
  .expect("duplicate names");
  assert!(matches!(duplicate, OrmError::Validation(_)), "{duplicate}");

  let empty = RoutingStorage::new(
    vec![(" ".to_string(), json_backend(&first).await)],
    RoutingConfig::new(),
  )
  .err()
  .expect("empty name");
  assert!(matches!(empty, OrmError::Validation(_)), "{empty}");

  let none = RoutingStorage::<TestBackend>::new(vec![], RoutingConfig::new())
    .err()
    .expect("no backends");
  assert!(matches!(none, OrmError::Validation(_)), "{none}");
}

#[test]
fn config_parses_from_runtime_json() {
  let config = RoutingConfig::from_json(&json!({
    "default": "primary",
    "routes": { "tasks": "analytics", "events": "archive" },
    "mirrors": ["backup", "backup"]
  }))
  .expect("config");
  assert_eq!(config.default_target(), Some("primary"));
  assert_eq!(config.target_for("tasks"), Some("analytics"));
  assert_eq!(config.target_for("notes"), Some("primary"));
  assert_eq!(config.mirrors().to_vec(), vec!["backup".to_string()]);

  assert!(RoutingConfig::from_json(&json!({"routes": {"tasks": ""}})).is_err());
  assert!(RoutingConfig::from_json(&json!({"routes": []})).is_err());
  assert!(RoutingConfig::from_json(&json!({"mirrors": "backup"})).is_err());
  assert!(RoutingConfig::from_json(&json!("primary")).is_err());
}
