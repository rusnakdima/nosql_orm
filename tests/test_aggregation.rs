// Aggregation pipeline parsing and execution: every stage round-trips,
// unknown stages are rejected instead of silently dropped, sorting is by
// value (not string), and `$exists` checks key presence.

use nosql_orm::aggregation::{AggregationPipeline, Stage};
use nosql_orm::provider::Storage;
use nosql_orm::providers::JsonProvider;
use serde_json::json;
use tempfile::TempDir;

#[test]
fn every_stage_round_trips_through_value() {
  let mut accumulators = std::collections::HashMap::new();
  accumulators.insert("total".to_string(), json!({"$sum": "$n"}));

  let stages = vec![
    Stage::Match(json!({"a": 1})),
    Stage::Group {
      id: json!("$group"),
      accumulators,
    },
    Stage::Sort {
      field: "n".to_string(),
      ascending: true,
    },
    Stage::Limit(5),
    Stage::Skip(2),
    Stage::Project(json!({"a": 1})),
    Stage::ReplaceRoot {
      new_root: json!("field"),
    },
  ];

  for stage in stages {
    let value = stage.to_value();
    let parsed =
      Stage::from_value(value.clone()).unwrap_or_else(|| panic!("stage must parse: {value}"));
    assert_eq!(parsed.to_value(), value, "round trip lost {value}");
  }
}

#[test]
fn an_unknown_stage_is_an_error_not_a_silent_drop() {
  let pipeline = vec![json!({"$match": {}}), json!({"$bogus": 1})];
  let error = AggregationPipeline::try_from(pipeline).unwrap_err();
  assert!(matches!(error, nosql_orm::error::OrmError::InvalidInput(_)));
}

async fn provider_with_numbers() -> (JsonProvider, TempDir) {
  let dir = TempDir::new().unwrap();
  let provider = JsonProvider::new(dir.path()).await.unwrap();
  for n in [10, 9, 100, 1] {
    provider
      .insert("items", json!({"id": n.to_string(), "n": n}))
      .await
      .unwrap();
  }
  (provider, dir)
}

#[tokio::test]
async fn sort_orders_numbers_numerically() {
  let (provider, _dir) = provider_with_numbers().await;
  let pipeline = AggregationPipeline::try_from(vec![json!({"$sort": {"n": 1}})]).unwrap();
  let docs = provider.aggregate("items", pipeline.build()).await.unwrap();
  let numbers: Vec<i64> = docs.iter().map(|d| d["n"].as_i64().unwrap()).collect();
  assert_eq!(numbers, vec![1, 9, 10, 100]);
}

#[tokio::test]
async fn exists_distinguishes_missing_from_null() {
  let (provider, _dir) = provider_with_numbers().await;
  provider
    .insert("items", json!({"id": "null", "present": null}))
    .await
    .unwrap();

  // Missing field: only `$exists: false` matches.
  let pipeline =
    AggregationPipeline::try_from(vec![json!({"$match": {"missing": {"$exists": false}}})])
      .unwrap();
  assert_eq!(
    provider
      .aggregate("items", pipeline.build())
      .await
      .unwrap()
      .len(),
    5
  );
  let pipeline =
    AggregationPipeline::try_from(vec![json!({"$match": {"missing": {"$exists": true}}})]).unwrap();
  assert_eq!(
    provider
      .aggregate("items", pipeline.build())
      .await
      .unwrap()
      .len(),
    0
  );

  // A present explicit null exists.
  let pipeline =
    AggregationPipeline::try_from(vec![json!({"$match": {"present": {"$exists": true}}})]).unwrap();
  let docs = provider.aggregate("items", pipeline.build()).await.unwrap();
  assert_eq!(docs.len(), 1);
  assert_eq!(docs[0]["id"], "null");
}
