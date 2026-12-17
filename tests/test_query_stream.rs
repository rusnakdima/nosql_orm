// Regression tests for QueryStream: multi-batch pagination must not repeat
// rows, skip must be honoured, limits must stop exactly, and provider errors
// must surface through the trait instead of ending the stream as if complete.

use nosql_orm::entity::{Entity, EntityMeta};
use nosql_orm::provider::Storage;
use nosql_orm::providers::JsonProvider;
use nosql_orm::repository::{QueryStreamTrait, Repository};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StreamRow {
  id: Option<String>,
  val: i64,
}

impl Entity for StreamRow {
  fn meta() -> EntityMeta {
    EntityMeta::new("stream_rows")
  }

  fn get_id(&self) -> Option<String> {
    self.id.clone()
  }

  fn set_id(&mut self, id: String) {
    self.id = Some(id);
  }
}

async fn provider_with_rows(rows: Vec<serde_json::Value>) -> (JsonProvider, tempfile::TempDir) {
  let dir = tempfile::TempDir::new().unwrap();
  let provider = JsonProvider::new(dir.path()).await.unwrap();
  for row in rows {
    provider.insert("stream_rows", row).await.unwrap();
  }
  (provider, dir)
}

#[tokio::test]
async fn streams_every_row_once_across_batches() {
  let rows = (0..250).map(|i| json!({ "val": i })).collect();
  let (provider, _dir) = provider_with_rows(rows).await;
  let repo = Repository::<StreamRow, _>::new(provider);

  let mut stream = repo
    .find_stream(None, None, None, Some("val".to_string()), true)
    .await
    .unwrap()
    .with_batch_size(100);

  let mut vals = Vec::new();
  while let Some(row) = stream.next_item().await.unwrap() {
    vals.push(row.val);
  }

  assert_eq!(vals, (0..250).collect::<Vec<_>>());
}

#[tokio::test]
async fn stream_honours_skip() {
  let rows = (0..20).map(|i| json!({ "val": i })).collect();
  let (provider, _dir) = provider_with_rows(rows).await;
  let repo = Repository::<StreamRow, _>::new(provider);

  let mut stream = repo
    .find_stream(None, Some(10), None, Some("val".to_string()), true)
    .await
    .unwrap()
    .with_batch_size(4);

  let mut vals = Vec::new();
  while let Some(row) = stream.next_item().await.unwrap() {
    vals.push(row.val);
  }

  assert_eq!(vals, (10..20).collect::<Vec<_>>());
}

#[tokio::test]
async fn stream_limit_stops_exactly() {
  let rows = (0..10).map(|i| json!({ "val": i })).collect();
  let (provider, _dir) = provider_with_rows(rows).await;
  let repo = Repository::<StreamRow, _>::new(provider);

  let mut stream = repo
    .find_stream(None, None, Some(5), Some("val".to_string()), true)
    .await
    .unwrap()
    .with_batch_size(3);

  let mut vals = Vec::new();
  while let Some(row) = stream.next_item().await.unwrap() {
    vals.push(row.val);
  }

  assert_eq!(vals, vec![0, 1, 2, 3, 4]);
}

#[tokio::test]
async fn stream_trait_surfaces_provider_errors() {
  // A row that does not deserialize into StreamRow makes the second batch
  // fail; the trait must yield that error instead of ending as if complete.
  let rows = vec![
    json!({"val": 0}),
    json!({"val": 1}),
    json!({"val": "not-a-number"}),
    json!({"val": 3}),
  ];
  let (provider, _dir) = provider_with_rows(rows).await;
  let repo = Repository::<StreamRow, _>::new(provider);

  let mut stream = repo
    .find_stream(None, None, None, None, true)
    .await
    .unwrap()
    .with_batch_size(2);

  assert!(stream.next().await.unwrap().is_ok());
  assert!(stream.next().await.unwrap().is_ok());
  assert!(stream.next().await.unwrap().is_err());
  // The stream is finished after an error; it does not retry the same batch.
  assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn batch_size_zero_is_rejected() {
  let (provider, _dir) = provider_with_rows(vec![json!({"val": 0})]).await;
  let repo = Repository::<StreamRow, _>::new(provider);

  let mut stream = repo
    .find_stream(None, None, None, None, true)
    .await
    .unwrap()
    .with_batch_size(0);

  assert!(stream.next_item().await.is_err());
}
