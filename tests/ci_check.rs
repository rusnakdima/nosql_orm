//! Public provider contracts and JSON tree storage behavior.
use nosql_orm::providers::json_tree::JsonTreeProvider;

#[tokio::test]
async fn prelude_storage_forwards_to_the_public_backend() {
  use nosql_orm::prelude::{JsonProvider, Storage};
  use nosql_orm::provider::{Capability, ConnectionHealth, StorageBackend};
  use std::sync::Arc;

  let root = tempfile::tempdir().unwrap();
  let backend: Arc<dyn StorageBackend> = Arc::new(JsonProvider::new(root.path()).await.unwrap());
  let doc = serde_json::json!({"id":"one","value":1});
  Storage::insert(&backend, "items", doc.clone())
    .await
    .unwrap();
  assert_eq!(
    backend.as_ref().find_by_id("items", "one").await.unwrap(),
    Some(doc)
  );
  assert!(Storage::supports(&backend, Capability::Transactions));
  let health: ConnectionHealth = backend.health().await.unwrap();
  assert_eq!(
    Storage::health_check(&backend).await.unwrap(),
    health.healthy
  );
}

#[test]
fn public_savepoint_validator_requires_an_identifier() {
  use nosql_orm::prelude::OrmError;
  use nosql_orm::provider::validate_savepoint_name;

  assert!(validate_savepoint_name("_batch_1").is_ok());
  assert!(matches!(
    validate_savepoint_name("1batch"),
    Err(OrmError::InvalidInput(_))
  ));
}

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

#[cfg(unix)]
#[tokio::test]
async fn tree_writes_preserve_normal_creation_mode_and_ignore_non_record_links() {
  use nosql_orm::provider::Storage;
  use std::os::unix::fs::{symlink, PermissionsExt};
  let root = tempfile::tempdir().unwrap();
  let dir = root.path().join("items");
  std::fs::create_dir(&dir).unwrap();
  let reference = dir.join("reference");
  std::fs::write(&reference, "").unwrap();
  symlink(dir.join("absent"), dir.join("unrelated")).unwrap();
  let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
  let provider = JsonTreeProvider::new_strict(root.path()).unwrap();
  assert!(provider.find_all("items").await.unwrap().is_empty());
  let doc = serde_json::json!({"id":"one"});
  provider.insert("items", doc.clone()).await.unwrap();
  assert_eq!(mode(&dir.join("one.json")), mode(&reference));
  provider.update("items", "one", doc).await.unwrap();
  assert_eq!(mode(&dir.join("one.json")), mode(&reference));
}

#[test]
fn compatibility_export_paths_resolve_to_the_same_types() {
  fn same<T>(_: std::marker::PhantomData<T>, _: std::marker::PhantomData<T>) {}

  // Intentional duplicates: the root re-export and the providers module
  // must name the same type.
  type Fallback = nosql_orm::providers::FallbackProvider<
    nosql_orm::providers::JsonProvider,
    nosql_orm::providers::JsonProvider,
  >;
  same(
    std::marker::PhantomData::<
      nosql_orm::FallbackProvider<
        nosql_orm::providers::JsonProvider,
        nosql_orm::providers::JsonProvider,
      >,
    >,
    std::marker::PhantomData::<Fallback>,
  );

  #[cfg(feature = "sql-mssql")]
  same(
    std::marker::PhantomData::<nosql_orm::new_providers::MssqlProvider>,
    std::marker::PhantomData::<nosql_orm::providers::sql::MssqlProvider>,
  );
  #[cfg(feature = "couchdb")]
  same(
    std::marker::PhantomData::<nosql_orm::new_providers::CouchDbProvider>,
    std::marker::PhantomData::<nosql_orm::providers::couchdb::CouchDbProvider>,
  );
}
