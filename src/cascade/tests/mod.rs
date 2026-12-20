use super::spec::CascadeSpec;
use super::CascadeManager;
use crate::provider::Storage;
use crate::providers::json::JsonProvider;
use serde_json::{json, Value};

async fn provider() -> (JsonProvider, tempfile::TempDir) {
  let dir = tempfile::tempdir().expect("tempdir");
  let provider = JsonProvider::new(dir.path()).await.expect("json provider");
  (provider, dir)
}

fn specs(value: Value) -> Vec<CascadeSpec> {
  CascadeSpec::parse(&value).expect("valid cascade")
}

#[tokio::test]
async fn a_single_entry_deletes_matching_rows() {
  let (provider, _dir) = provider().await;
  for (id, author) in [("p1", "u1"), ("p2", "u1"), ("p3", "u2")] {
    provider
      .insert("posts", json!({ "id": id, "author_id": author }))
      .await
      .unwrap();
  }

  let specs = specs(json!([{ "collection": "posts", "field": "author_id" }]));
  let deleted = CascadeManager::new(provider.clone())
    .delete_related("u1", &specs)
    .await
    .unwrap();

  assert_eq!(deleted, 2);
  let rows = provider
    .find_many("posts", None, None, None, None, true)
    .await
    .unwrap();
  assert_eq!(rows.len(), 1);
  assert_eq!(rows[0]["id"], json!("p3"));
}

#[tokio::test]
async fn multiple_entries_each_delete() {
  let (provider, _dir) = provider().await;
  provider
    .insert("posts", json!({ "id": "p1", "author_id": "u1" }))
    .await
    .unwrap();
  provider
    .insert("comments", json!({ "id": "c1", "user_id": "u1" }))
    .await
    .unwrap();
  provider
    .insert("comments", json!({ "id": "c2", "user_id": "u1" }))
    .await
    .unwrap();
  provider
    .insert("comments", json!({ "id": "c3", "user_id": "u2" }))
    .await
    .unwrap();

  let specs = specs(json!([
    { "collection": "posts", "field": "author_id" },
    { "collection": "comments", "field": "user_id" }
  ]));
  let deleted = CascadeManager::new(provider.clone())
    .delete_related("u1", &specs)
    .await
    .unwrap();

  assert_eq!(deleted, 3);
  assert_eq!(provider.count("posts", None).await.unwrap(), 0);
  assert_eq!(provider.count("comments", None).await.unwrap(), 1);
}

#[tokio::test]
async fn an_absent_option_cascades_nothing() {
  let (provider, _dir) = provider().await;
  provider
    .insert("posts", json!({ "id": "p1", "author_id": "u1" }))
    .await
    .unwrap();

  let specs = specs(Value::Null);
  assert!(specs.is_empty());
  let deleted = CascadeManager::new(provider.clone())
    .delete_related("u1", &specs)
    .await
    .unwrap();

  assert_eq!(deleted, 0);
  assert_eq!(provider.count("posts", None).await.unwrap(), 1);
}

// A related collection with no matching rows (or none at all) is not an
// error and does not stop the remaining entries.
#[tokio::test]
async fn a_related_collection_with_no_rows_contributes_zero() {
  let (provider, _dir) = provider().await;
  provider
    .insert("posts", json!({ "id": "p1", "author_id": "u1" }))
    .await
    .unwrap();

  let specs = specs(json!([
    { "collection": "never_written", "field": "owner_id" },
    { "collection": "posts", "field": "author_id" }
  ]));
  let deleted = CascadeManager::new(provider.clone())
    .delete_related("u1", &specs)
    .await
    .unwrap();

  assert_eq!(deleted, 1);
}

#[test]
fn parse_accepts_and_trims_the_documented_shape() {
  let parsed = CascadeSpec::parse(&json!([
    { "collection": " posts ", "field": " author_id ", "note": "extra keys are ignored" }
  ]))
  .unwrap();
  assert_eq!(parsed, vec![CascadeSpec::new("posts", "author_id")]);
}

#[test]
fn parse_rejects_malformed_payloads() {
  let cases = [
    (json!("posts"), "array"),
    (json!([[]]), "cascade[0]"),
    (json!([{}]), "collection"),
    (json!([{ "collection": "posts" }]), "field"),
    (
      json!([{ "collection": "", "field": "id" }]),
      "must not be empty",
    ),
    (
      json!([{ "collection": "posts", "field": 7 }]),
      "must be a string",
    ),
  ];

  for (payload, needle) in cases {
    let error = CascadeSpec::parse(&payload).expect_err("invalid payload");
    let message = error.to_string();
    assert!(
      message.contains(needle),
      "{} does not mention {}",
      message,
      needle
    );
  }
}

#[test]
fn a_spec_filters_on_its_field() {
  let spec = CascadeSpec::new("posts", "author_id");
  let filter = spec.as_filter("u1");
  assert!(filter.matches(&json!({ "author_id": "u1" })));
  assert!(!filter.matches(&json!({ "author_id": "u2" })));
}
