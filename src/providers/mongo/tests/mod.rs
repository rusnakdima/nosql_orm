use super::filter::filter_to_doc;
use crate::error::{OrmError, OrmResult};
use crate::query::Filter;
use mongodb::bson::doc;
use serde_json::json;

#[test]
fn an_id_filter_queries_the_bson_primary_key() {
  let query = filter_to_doc(&Filter::Eq("id".to_string(), json!("n1")))
    .unwrap_or_else(|error| panic!("filter conversion failed: {error}"));
  assert_eq!(query, doc! { "_id": "n1" });
  assert!(!query.contains_key("id"));
}

#[test]
fn a_dotted_id_path_stays_a_nested_field() {
  let query = filter_to_doc(&Filter::Eq("config.id".to_string(), json!("n1")))
    .unwrap_or_else(|error| panic!("filter conversion failed: {error}"));
  assert_eq!(query, doc! { "config.id": "n1" });
}

#[test]
fn every_field_bearing_filter_translates_the_exact_id_name() {
  let filters = [
    Filter::Ne("id".to_string(), json!(1)),
    Filter::Gt("id".to_string(), json!(1)),
    Filter::Gte("id".to_string(), json!(1)),
    Filter::Lt("id".to_string(), json!(1)),
    Filter::Lte("id".to_string(), json!(1)),
    Filter::In("id".to_string(), vec![json!(1), json!(2)]),
    Filter::NotIn("id".to_string(), vec![json!(1)]),
    Filter::ArrayContains("id".to_string(), json!(1)),
    Filter::Contains("id".to_string(), "abc".to_string()),
    Filter::StartsWith("id".to_string(), "ab".to_string()),
    Filter::EndsWith("id".to_string(), "bc".to_string()),
    Filter::Like("id".to_string(), "a%".to_string()),
    Filter::IsNull("id".to_string()),
    Filter::IsNotNull("id".to_string()),
    Filter::Between("id".to_string(), json!(1), json!(2)),
  ];
  for filter in filters {
    let query =
      filter_to_doc(&filter).unwrap_or_else(|error| panic!("filter conversion failed: {error}"));
    assert!(
      query.contains_key("_id"),
      "{filter:?} must query _id: {query}"
    );
    assert!(
      !query.contains_key("id"),
      "{filter:?} must not query id: {query}"
    );
  }
}

#[ignore]
#[tokio::test]
async fn mongo_insert_requires_live_server() -> OrmResult<()> {
  // Needs a live MongoDB server, so there is nothing to assert offline.
  // Report the missing capability as an error instead of panicking.
  Err(OrmError::NotSupported(
    "mongo insert needs a live MongoDB server".to_string(),
  ))
}

#[ignore]
#[tokio::test]
async fn mongo_find_by_id_requires_live_server() -> OrmResult<()> {
  // Needs a live MongoDB server, so there is nothing to assert offline.
  // Report the missing capability as an error instead of panicking.
  Err(OrmError::NotSupported(
    "mongo find_by_id needs a live MongoDB server".to_string(),
  ))
}
