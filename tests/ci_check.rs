//! T9.9 / nosql_orm CI — verifies the json_tree refactor preserved storage
//! trait surface and removed unused id/base plumbing. Compile-coded pass/fail.
use nosql_orm::providers::json_tree::JsonTreeProvider;

#[test]
fn json_tree_provider_has_no_id_base_plumbing() {
  // Refactor contract: json_tree no longer hardcodes app identity or
  // id/base plumbing (e.g. "designer" hardcoded app id). Constructing
  // JsonTreeProvider must work with only a base directory path.
  let _provider = JsonTreeProvider::new("/tmp/ci-check-store");
}

#[test]
fn storage_trait_impl_for_json_tree() {
  // If the Storage / StorageBackend traits were broken by removing
  // id/base plumbing, this line fails to compile (trait impl missing).
  fn check<P: nosql_orm::provider::Storage + Clone + Send + Sync + 'static>() {}
  check::<JsonTreeProvider>();
}

#[tokio::test]
async fn strict_reads_report_malformed_records_and_preserve_legacy_reads() {
  use nosql_orm::provider::Storage;
  let root = tempfile::tempdir().unwrap();
  let path = root.path().join("items");
  std::fs::create_dir_all(&path).unwrap();
  std::fs::write(path.join("broken.json"), "{").unwrap();
  let legacy = JsonTreeProvider::new(root.path()).unwrap();
  let strict = JsonTreeProvider::new_strict(root.path()).unwrap();
  assert!(legacy.find_all("items").await.unwrap().is_empty());
  assert!(strict.find_all("items").await.is_err());
}

#[tokio::test]
async fn stale_writer_cannot_replace_an_insert_or_forget_a_failed_delete() {
  use nosql_orm::{error::OrmError, provider::Storage};
  use serde_json::json;
  let root = tempfile::tempdir().unwrap();
  let first = JsonTreeProvider::new_strict(root.path()).unwrap();
  let second = JsonTreeProvider::new_strict(root.path()).unwrap();
  assert!(second.find_all("items").await.unwrap().is_empty());
  let original = json!({"id":"one","value":1});
  first.insert("items", original.clone()).await.unwrap();
  assert!(matches!(
    second.insert("items", json!({"id":"one","value":2})).await,
    Err(OrmError::Duplicate(_))
  ));
  let path = root.path().join("items/one.json");
  assert_eq!(
    serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap(),
    original
  );
  std::fs::remove_file(&path).unwrap();
  std::fs::create_dir(&path).unwrap();
  assert!(matches!(
    first.delete("items", "one").await,
    Err(OrmError::Io(_))
  ));
  assert_eq!(
    first.find_by_id("items", "one").await.unwrap(),
    Some(original)
  );
}
