// Contract tests for JsonTreeProvider, the directory-per-document JSON
// backend.

use nosql_orm::provider::Storage;
use nosql_orm::providers::{JsonProvider, JsonTreeProvider};
use serde_json::json;
use tempfile::TempDir;

async fn provider() -> (JsonTreeProvider, TempDir) {
  let dir = TempDir::new().unwrap();
  let provider = JsonTreeProvider::new(dir.path()).unwrap();
  (provider, dir)
}

#[tokio::test]
async fn delete_many_none_removes_every_document() {
  let (provider, _dir) = provider().await;
  for i in 0..3 {
    provider
      .insert("items", json!({"id": format!("{}", i), "n": i}))
      .await
      .unwrap();
  }

  // `None` means match-all, the same contract as the JSON and SQL providers.
  let removed = provider.delete_many("items", None).await.unwrap();
  assert_eq!(removed, 3);
  assert_eq!(provider.count("items", None).await.unwrap(), 0);
}

#[tokio::test]
async fn both_json_providers_validate_collection_names_the_same_way() {
  let dir = TempDir::new().unwrap();
  let flat = JsonProvider::new(dir.path()).await.unwrap();
  let tree = JsonTreeProvider::new(dir.path()).unwrap();

  let long = "x".repeat(256);
  for bad in ["", "../escape", "a/b", "a\\b", ".hidden", long.as_str()] {
    let flat_rejected = flat.insert(bad, json!({"id": "1"})).await.is_err();
    let tree_rejected = tree.insert(bad, json!({"id": "1"})).await.is_err();
    assert!(flat_rejected, "flat provider accepted {bad:?}");
    assert_eq!(
      flat_rejected, tree_rejected,
      "providers disagree about {bad:?}"
    );
  }
}

#[tokio::test]
async fn insert_without_an_id_mints_one_like_the_flat_provider() {
  let (tree, _dir) = provider().await;
  let stored = tree.insert("items", json!({"n": 1})).await.unwrap();
  assert!(stored["id"].as_str().is_some_and(|id| !id.is_empty()));
}

#[tokio::test]
async fn patch_applies_inc_like_the_flat_provider() {
  let (tree, _dir) = provider().await;
  tree
    .insert("items", json!({"id": "1", "score": 2}))
    .await
    .unwrap();

  let patched = tree
    .patch("items", "1", json!({"$inc": {"score": 3}, "tier": "gold"}))
    .await
    .unwrap();
  assert_eq!(patched["score"], 5);
  assert_eq!(patched["tier"], "gold");
}

#[tokio::test]
async fn an_absent_collection_reads_as_empty() {
  let (provider, _dir) = provider().await;
  assert!(provider
    .find_many("never_written", None, None, None, None, true)
    .await
    .unwrap()
    .is_empty());
  assert_eq!(provider.count("never_written", None).await.unwrap(), 0);
  assert!(provider
    .find_by_id("never_written", "x")
    .await
    .unwrap()
    .is_none());
  assert_eq!(
    provider
      .update_many("never_written", None, json!({"a": 1}))
      .await
      .unwrap(),
    0
  );
  assert_eq!(
    provider.delete_many("never_written", None).await.unwrap(),
    0
  );
}

#[tokio::test]
async fn delete_many_with_a_filter_removes_only_matches() {
  let (provider, _dir) = provider().await;
  for i in 0..3 {
    provider
      .insert("items", json!({"id": format!("{}", i), "n": i}))
      .await
      .unwrap();
  }

  let removed = provider
    .delete_many(
      "items",
      Some(nosql_orm::query::Filter::Lt("n".to_string(), json!(2))),
    )
    .await
    .unwrap();
  assert_eq!(removed, 2);
  assert_eq!(provider.count("items", None).await.unwrap(), 1);
}

#[tokio::test]
async fn a_symlink_cycle_terminates_instead_of_overflowing() {
  #[cfg(unix)]
  {
    use std::os::unix::fs::symlink;

    let (provider, dir) = provider().await;
    provider.insert("items", json!({"id": "1"})).await.unwrap();
    symlink(
      dir.path().join("items"),
      dir.path().join("items").join("loop"),
    )
    .unwrap();

    // A fresh provider reads from disk; the cycle must terminate.
    let reopened = JsonTreeProvider::new(dir.path()).unwrap();
    let all = reopened.find_all("items").await.unwrap();
    assert_eq!(all.len(), 1);
  }
}

#[tokio::test]
async fn list_collections_reports_document_counts() {
  use nosql_orm::provider::SchemaIntrospection;

  let (provider, _dir) = provider().await;
  provider.insert("items", json!({"id": "1"})).await.unwrap();
  provider.insert("items", json!({"id": "2"})).await.unwrap();

  let collections = provider.list_collections().await.unwrap();
  let items = collections
    .iter()
    .find(|c| c.name == "items")
    .expect("items is listed");
  assert_eq!(items.document_count, 2);
}
