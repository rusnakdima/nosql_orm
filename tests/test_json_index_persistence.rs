//! Characterization test: a JsonProvider index declaration is bookkeeping
//! that must survive create/drop and a provider restart. Before this test the
//! three methods were no-ops and a declared index was silently discarded.

use tempfile::TempDir;

use nosql_orm::nosql_index::NosqlIndex;
use nosql_orm::provider::Storage;
use nosql_orm::providers::json::JsonProvider;

#[tokio::test]
async fn declared_indexes_round_trip_through_create_drop_and_restart() {
  let temp = TempDir::new().unwrap();
  let provider = JsonProvider::new(temp.path()).await.unwrap();

  assert!(
    provider.list_indexes("items").await.unwrap().is_empty(),
    "a fresh collection has no declared indexes"
  );

  provider
    .create_index(
      "items",
      &NosqlIndex::single("email", 1).name("idx_email").unique(),
    )
    .await
    .unwrap();
  provider
    .create_index("items", &NosqlIndex::single("name", 1).name("idx_name"))
    .await
    .unwrap();

  let listed = provider.list_indexes("items").await.unwrap();
  assert_eq!(listed.len(), 2, "both declared indexes are reported");
  let email = listed.iter().find(|i| i.name == "idx_email").unwrap();
  assert_eq!(email.fields, vec!["email".to_string()]);
  assert!(email.unique);
  assert_eq!(email.collection, "items");

  // Persistence: a new provider over the same directory sees the declarations.
  let reopened = JsonProvider::new(temp.path()).await.unwrap();
  assert_eq!(reopened.list_indexes("items").await.unwrap().len(), 2);

  // Drop removes exactly one and survives a restart too.
  provider.drop_index("items", "idx_email").await.unwrap();
  assert_eq!(provider.list_indexes("items").await.unwrap().len(), 1);
  let reopened = JsonProvider::new(temp.path()).await.unwrap();
  let remaining = reopened.list_indexes("items").await.unwrap();
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].name, "idx_name");
}

#[tokio::test]
async fn indexes_are_per_collection() {
  let temp = TempDir::new().unwrap();
  let provider = JsonProvider::new(temp.path()).await.unwrap();

  provider
    .create_index(
      "users",
      &NosqlIndex::single("email", 1).name("idx_users_email"),
    )
    .await
    .unwrap();

  assert_eq!(provider.list_indexes("users").await.unwrap().len(), 1);
  assert!(
    provider.list_indexes("orders").await.unwrap().is_empty(),
    "an index on one collection is not reported on another"
  );
}

#[tokio::test]
async fn dropping_a_collection_drops_its_indexes() {
  use nosql_orm::provider::AdminCommands;

  let temp = TempDir::new().unwrap();
  let provider = JsonProvider::new(temp.path()).await.unwrap();
  provider.create_collection("items", None).await.unwrap();
  provider
    .create_index("items", &NosqlIndex::single("email", 1).name("idx_email"))
    .await
    .unwrap();
  assert_eq!(provider.list_indexes("items").await.unwrap().len(), 1);

  provider.drop_collection("items").await.unwrap();
  assert!(provider.list_indexes("items").await.unwrap().is_empty());
  // The removal is persisted, not just in memory.
  let reopened = JsonProvider::new(temp.path()).await.unwrap();
  assert!(reopened.list_indexes("items").await.unwrap().is_empty());
}

#[tokio::test]
async fn renaming_a_collection_moves_its_indexes() {
  use nosql_orm::provider::AdminCommands;

  let temp = TempDir::new().unwrap();
  let provider = JsonProvider::new(temp.path()).await.unwrap();
  provider.create_collection("items", None).await.unwrap();
  provider
    .create_index("items", &NosqlIndex::single("email", 1).name("idx_email"))
    .await
    .unwrap();

  provider
    .rename_collection("items", "renamed")
    .await
    .unwrap();
  assert!(provider.list_indexes("items").await.unwrap().is_empty());
  let moved = provider.list_indexes("renamed").await.unwrap();
  assert_eq!(moved.len(), 1);
  assert_eq!(moved[0].collection, "renamed");
}

#[tokio::test]
async fn indexes_live_beside_the_collections() {
  let temp = TempDir::new().unwrap();
  // The normal app shape: collections under data/.
  tokio::fs::create_dir(temp.path().join("data"))
    .await
    .unwrap();
  let provider = JsonProvider::new(temp.path()).await.unwrap();
  provider
    .create_index("items", &NosqlIndex::single("email", 1).name("idx_email"))
    .await
    .unwrap();

  assert!(
    temp.path().join("data/_indexes.json").exists(),
    "the index file sits beside the collections it describes"
  );
  assert!(!temp.path().join("_indexes.json").exists());
}

#[tokio::test]
async fn a_legacy_index_file_in_the_base_directory_is_still_read() {
  use nosql_orm::admin_types::IndexInfo;

  let temp = TempDir::new().unwrap();
  tokio::fs::create_dir(temp.path().join("data"))
    .await
    .unwrap();
  let mut indexes = std::collections::HashMap::new();
  indexes.insert(
    "items".to_string(),
    vec![IndexInfo {
      name: "idx_legacy".to_string(),
      collection: "items".to_string(),
      fields: vec!["email".to_string()],
      index_type: "SingleField".to_string(),
      unique: false,
      sparse: false,
    }],
  );
  tokio::fs::write(
    temp.path().join("_indexes.json"),
    serde_json::to_string(&indexes).unwrap(),
  )
  .await
  .unwrap();

  let provider = JsonProvider::new(temp.path()).await.unwrap();
  let listed = provider.list_indexes("items").await.unwrap();
  assert_eq!(listed.len(), 1);
  assert_eq!(listed[0].name, "idx_legacy");
}

#[tokio::test]
async fn a_corrupt_index_file_is_preserved_not_discarded() {
  let temp = TempDir::new().unwrap();
  tokio::fs::write(temp.path().join("_indexes.json"), "not json")
    .await
    .unwrap();

  let provider = JsonProvider::new(temp.path()).await.unwrap();
  assert!(provider.list_indexes("items").await.unwrap().is_empty());
  // The unreadable file is moved aside for recovery, not overwritten.
  assert!(temp.path().join("_indexes.json.corrupt").exists());
}
