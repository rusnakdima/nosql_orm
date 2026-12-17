// The shared write-buffer transaction (`WriteBufferStorage`, aliased as
// MongoTxStorage/RedisTxStorage): a queued mutation is applied only on
// commit and discarded on rollback, and the wrapper implements
// `TransactionControl` like a native provider.

use nosql_orm::admin_types::TransactionId;
use nosql_orm::provider::{Storage, TransactionControl};
use nosql_orm::providers::JsonProvider;
use nosql_orm::write_buffer::WriteBufferStorage;
use serde_json::json;
use tempfile::TempDir;

async fn fixture() -> (WriteBufferStorage<JsonProvider>, JsonProvider, TempDir) {
  let dir = TempDir::new().unwrap();
  let inner = JsonProvider::new(dir.path()).await.unwrap();
  (WriteBufferStorage::new(inner.clone()), inner, dir)
}

#[tokio::test]
async fn rollback_discards_every_pending_write() {
  let (buffer, inner, _dir) = fixture().await;
  inner.insert("items", json!({"id": "base"})).await.unwrap();

  let tx = buffer.begin_transaction().await.unwrap();
  assert!(buffer.is_transaction_active().await.unwrap());

  buffer.insert("items", json!({"id": "1"})).await.unwrap();
  buffer
    .update("items", "base", json!({"id": "base", "n": 1}))
    .await
    .unwrap();
  buffer
    .patch("items", "base", json!({"x": 1}))
    .await
    .unwrap();
  buffer
    .update_many("items", None, json!({"bulk": true}))
    .await
    .unwrap();
  buffer.delete_many("items", None).await.unwrap();

  buffer.rollback_transaction(tx).await.unwrap();
  assert!(!buffer.is_transaction_active().await.unwrap());

  // Nothing from the transaction reached the store.
  assert_eq!(inner.count("items", None).await.unwrap(), 1);
  let base = inner.find_by_id("items", "base").await.unwrap().unwrap();
  assert!(base.get("n").is_none());
  assert!(base.get("bulk").is_none());
}

#[tokio::test]
async fn commit_applies_pending_writes_in_order() {
  let (buffer, inner, _dir) = fixture().await;

  let tx = buffer.begin_transaction().await.unwrap();
  buffer
    .insert("items", json!({"id": "1", "n": 1}))
    .await
    .unwrap();
  // Patch runs after the insert, so it sees the inserted row.
  buffer
    .patch("items", "1", json!({"$inc": {"n": 1}}))
    .await
    .unwrap();
  // The final update wins over the patch.
  buffer
    .update("items", "1", json!({"id": "1", "n": 10}))
    .await
    .unwrap();
  buffer.commit_transaction(tx).await.unwrap();

  let stored = inner.find_by_id("items", "1").await.unwrap().unwrap();
  assert_eq!(stored["n"], 10);
}

#[tokio::test]
async fn a_mismatched_transaction_id_changes_nothing() {
  let (buffer, inner, _dir) = fixture().await;

  let tx = buffer.begin_transaction().await.unwrap();
  buffer.insert("items", json!({"id": "1"})).await.unwrap();

  let other = TransactionId::new("other".to_string());
  assert!(buffer.commit_transaction(other.clone()).await.is_err());
  assert!(buffer.rollback_transaction(other).await.is_err());

  buffer.rollback_transaction(tx).await.unwrap();
  assert_eq!(inner.count("items", None).await.unwrap(), 0);
}

#[tokio::test]
async fn compatibility_aliases_share_one_transaction_implementation() {
  let dir = TempDir::new().unwrap();
  let inner = JsonProvider::new(dir.path()).await.unwrap();
  let mongo: nosql_orm::MongoTxStorage<JsonProvider> =
    nosql_orm::MongoTxStorage::new(inner.clone());
  let redis: nosql_orm::RedisTxStorage<JsonProvider> =
    nosql_orm::RedisTxStorage::new(inner.clone());

  let tx = mongo.begin_transaction().await.unwrap();
  mongo.insert("items", json!({"id": "1"})).await.unwrap();
  mongo.commit_transaction(tx).await.unwrap();
  assert_eq!(inner.count("items", None).await.unwrap(), 1);

  let tx = redis.begin_transaction().await.unwrap();
  redis.insert("items", json!({"id": "2"})).await.unwrap();
  redis.rollback_transaction(tx).await.unwrap();
  assert_eq!(inner.count("items", None).await.unwrap(), 1);
}
