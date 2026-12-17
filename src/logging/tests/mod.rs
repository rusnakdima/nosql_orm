// tracing-test enables only the crate the test lives in, so this test lives
// inside the library: events target `nosql_orm::query` and are captured.

#[tracing_test::traced_test]
#[tokio::test]
async fn query_logger_emits_a_line_per_query() {
  use crate::provider::Storage;
  use crate::providers::JsonProvider;

  let dir = tempfile::tempdir().expect("temp dir");
  let provider = JsonProvider::new(dir.path()).await.expect("json provider");
  let logger = super::QueryLogger::new(provider);

  logger
    .insert("items", serde_json::json!({"id": "1"}))
    .await
    .unwrap();
  logger
    .find_many("items", None, None, None, None, true)
    .await
    .unwrap();

  assert!(logs_contain("query FIND_MANY collection=items"));
  assert!(logs_contain("result FIND_MANY collection=items count=1"));
}

#[tracing_test::traced_test]
#[tokio::test]
async fn query_logger_is_silent_when_disabled() {
  use crate::provider::Storage;
  use crate::providers::JsonProvider;

  let dir = tempfile::tempdir().expect("temp dir");
  let provider = JsonProvider::new(dir.path()).await.expect("json provider");
  let logger = super::QueryLogger::new(provider);
  logger.disable().await;

  logger
    .insert("items", serde_json::json!({"id": "1"}))
    .await
    .unwrap();

  assert!(!logs_contain("query INSERT collection=items"));
}
