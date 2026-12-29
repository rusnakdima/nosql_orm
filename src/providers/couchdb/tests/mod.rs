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
