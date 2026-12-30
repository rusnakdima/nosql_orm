use crate::error::OrmResult;
use crate::providers::elasticsearch::ElasticsearchProvider;

#[ignore = "needs a running Elasticsearch"]
#[tokio::test]
async fn elasticsearch_insert_requires_live_server() -> OrmResult<()> {
  let p = ElasticsearchProvider::connect("http://127.0.0.1:9200").await?;
  Ok(())
}

#[test]
fn module_compiles() {
  let _ = std::mem::size_of::<ElasticsearchProvider>();
}

#[test]
fn provider_parsing_elasticsearch() {
  crate::providers::kv_common::assert_http_cases(|input| {
    let (base, creds, api_key) = super::parse_base(input);
    assert_eq!(api_key, None);
    (base, creds)
  });
}

#[tokio::test]
async fn provider_parsing_elasticsearch_config() -> OrmResult<()> {
  let config = crate::provider::ProviderConfig::new("http://localhost:9200/index/")
    .with_option("api_key", "fixture");
  let provider = ElasticsearchProvider::from_config(&config).await?;
  assert_eq!(provider.base, "http://localhost:9200/index");
  assert_eq!(provider.creds(), None);
  assert_eq!(provider.api_key().as_deref(), Some("fixture"));
  Ok(())
}
