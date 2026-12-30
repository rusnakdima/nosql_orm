use crate::error::OrmResult;
use crate::providers::couchdb::CouchDbProvider;

#[ignore = "needs a running CouchDB"]
#[tokio::test]
async fn couchdb_insert_requires_live_server() -> OrmResult<()> {
  let p = CouchDbProvider::connect("http://127.0.0.1:5984").await?;
  Ok(())
}

#[test]
fn module_compiles() {
  let _ = std::mem::size_of::<CouchDbProvider>();
}

#[test]
fn distinguish_probe_refusals_from_unavailable_and_successful_servers() {
  use reqwest::StatusCode;
  let probe = CouchDbProvider::probe_status;
  assert!(probe(StatusCode::OK).unwrap());
  assert!(!probe(StatusCode::SERVICE_UNAVAILABLE).unwrap());
  for (status, hint) in [
    (StatusCode::UNAUTHORIZED, "credentials"),
    (StatusCode::FORBIDDEN, "permissions"),
  ] {
    let message = probe(status).unwrap_err().to_string();
    assert!(message.contains(hint));
    assert!(message.contains(status.as_str()));
  }
}

#[test]
fn provider_parsing_couchdb() {
  crate::providers::kv_common::assert_http_cases(super::parse_base);
}

#[tokio::test]
async fn provider_parsing_couchdb_config() -> OrmResult<()> {
  let partial = crate::provider::ProviderConfig::new("http://example:test@localhost:5984/db/")
    .with_option("username", "override");
  let provider = CouchDbProvider::from_config(&partial).await?;
  assert_eq!(provider.base, "http://localhost:5984/db");
  assert_eq!(provider.creds(), Some(("example".into(), "test".into())));
  let complete = partial.with_option("password", "fixture");
  let provider = CouchDbProvider::from_config(&complete).await?;
  assert_eq!(
    provider.creds(),
    Some(("override".into(), "fixture".into()))
  );
  Ok(())
}
