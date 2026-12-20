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
fn contains_treats_the_value_as_a_literal() {
  // User text is never a regex: metacharacters are escaped, so this is a
  // literal substring match, not a ReDoS/injection vector.
  let query = filter_to_doc(&Filter::Contains("name".to_string(), "a(b)+$".to_string())).unwrap();
  assert_eq!(
    query,
    doc! { "name": { "$regex": "a\\(b\\)\\+\\$", "$options": "i" } }
  );
}

#[test]
fn like_translates_sql_wildcards_to_an_anchored_regex() {
  let query = filter_to_doc(&Filter::Like("name".to_string(), "a_c%".to_string())).unwrap();
  assert_eq!(
    query,
    doc! { "name": { "$regex": "^a.c.*$", "$options": "i" } }
  );
}

#[test]
fn null_filters_agree_with_the_is_null_contract() {
  // SQL IS NULL is the reference: IsNull, Eq(null) and Ne(null) must mean
  // the same thing here. In MongoDB `{field: null}` matches both a missing
  // field and an explicit null, and `$ne: null` excludes both.
  let is_null = filter_to_doc(&Filter::IsNull("email".to_string())).unwrap();
  let eq_null = filter_to_doc(&Filter::Eq("email".to_string(), json!(null))).unwrap();
  assert_eq!(is_null, doc! { "email": null });
  assert_eq!(eq_null, is_null);

  let is_not_null = filter_to_doc(&Filter::IsNotNull("email".to_string())).unwrap();
  let ne_null = filter_to_doc(&Filter::Ne("email".to_string(), json!(null))).unwrap();
  assert_eq!(ne_null, doc! { "email": { "$ne": null } });
  assert_eq!(is_not_null, ne_null);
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

// ── watch: Mongo change streams and their polling fallback ───────────────

mod watch_tests {
  use crate::cdc::{ChangeEvent, ChangeOp};
  use crate::events::watch::{watch, Watch, WatchConfig, WatchMode};
  use crate::provider::{AdminCommands, Storage};
  use crate::providers::mongo::watch::{stream_event_to_change, unsupported_change_stream};
  use crate::providers::mongo::MongoProvider;
  use mongodb::bson::{doc, from_document, Document};
  use mongodb::change_stream::event::ChangeStreamEvent;
  use serde_json::json;
  use std::time::Duration;

  const LIVE_URI_ENV: &str = "NOSQL_ORM_MONGO_URI";
  const DEFAULT_LIVE_URI: &str = "mongodb://127.0.0.1:27018";

  struct Live {
    provider: MongoProvider,
    uri: String,
    database: String,
    collection: String,
  }

  // A live deployment is optional: when nothing listens, the test returns
  // early instead of failing the suite.
  async fn live() -> Option<Live> {
    let uri = std::env::var(LIVE_URI_ENV).unwrap_or_else(|_| DEFAULT_LIVE_URI.to_string());
    let database = format!("nosql_orm_watch_{}", uuid::Uuid::new_v4().simple());
    let provider = tokio::time::timeout(
      Duration::from_secs(3),
      MongoProvider::connect(&uri, &database),
    )
    .await
    .ok()?
    .ok()?;
    match tokio::time::timeout(Duration::from_secs(3), provider.health_check()).await {
      Ok(Ok(true)) => Some(Live {
        provider,
        uri,
        database,
        collection: format!("watched_{}", uuid::Uuid::new_v4().simple()),
      }),
      _ => None,
    }
  }

  async fn recv(watch: &mut Watch) -> ChangeEvent {
    tokio::time::timeout(Duration::from_secs(10), watch.recv())
      .await
      .expect("the watch delivered an event in time")
      .expect("the watch is still open")
  }

  // The exact driver error for `$changeStream` on a deployment without
  // change streams is a server command error; the classifier must not
  // swallow real failures (auth, duplicates, network).
  #[test]
  fn only_deployment_errors_classify_as_unsupported_streams() {
    assert!(unsupported_change_stream(
      40573,
      "The $changeStream stage is only supported on replica sets or mongos"
    ));
    assert!(unsupported_change_stream(
      0,
      "The $changeStream stage is only supported on replica sets"
    ));
    assert!(unsupported_change_stream(
      0,
      "Unrecognized pipeline stage name: '$changeStream'"
    ));
    assert!(!unsupported_change_stream(
      11000,
      "E11000 duplicate key error collection"
    ));
    assert!(!unsupported_change_stream(
      13,
      "not authorized on db to execute command"
    ));
    assert!(!unsupported_change_stream(0, "connection refused"));
  }

  fn event(document: Document) -> ChangeStreamEvent<Document> {
    from_document(document).expect("a change stream event document deserializes")
  }

  // The driver's event shape becomes the shared ChangeEvent vocabulary.
  #[test]
  fn change_stream_events_become_change_events() {
    let insert = event(doc! {
      "_id": {"_data": "token-1"},
      "operationType": "insert",
      "documentKey": {"_id": "w1"},
      "fullDocument": {"_id": "w1", "title": "first"},
    });
    let change = stream_event_to_change("tasks", insert)
      .expect("conversion")
      .expect("an insert event");
    assert!(matches!(change.op, ChangeOp::Insert));
    assert_eq!(change.collection, "tasks");
    assert_eq!(change.id, "w1");
    assert!(change.before.is_none());
    assert_eq!(change.after.expect("after")["title"], json!("first"));

    let update = event(doc! {
      "_id": {"_data": "token-2"},
      "operationType": "update",
      "documentKey": {"_id": "w1"},
      "fullDocument": {"_id": "w1", "title": "second"},
    });
    let change = stream_event_to_change("tasks", update)
      .expect("conversion")
      .expect("an update event");
    assert!(matches!(change.op, ChangeOp::Update));
    assert_eq!(change.after.expect("after")["title"], json!("second"));

    let delete = event(doc! {
      "_id": {"_data": "token-3"},
      "operationType": "delete",
      "documentKey": {"_id": "w1"},
    });
    let change = stream_event_to_change("tasks", delete)
      .expect("conversion")
      .expect("a delete event");
    assert!(matches!(change.op, ChangeOp::Delete));
    assert_eq!(change.id, "w1");
    assert!(change.after.is_none());

    // Housekeeping events of a stream are not document changes.
    let invalidate = event(doc! {
      "_id": {"_data": "token-4"},
      "operationType": "invalidate",
    });
    assert!(stream_event_to_change("tasks", invalidate)
      .expect("conversion")
      .is_none());
  }

  // End to end against the real deployment: whichever mechanism is
  // available, the watch delivers insert, update and delete.
  #[tokio::test]
  async fn a_live_watch_delivers_insert_update_and_delete() {
    let Some(live) = live().await else { return };
    let mut watch = watch(
      &live.provider,
      WatchConfig::new(&live.collection).with_poll_interval(Duration::from_millis(20)),
    )
    .await
    .expect("watch opens");

    live
      .provider
      .insert(&live.collection, json!({"id": "w1", "title": "first"}))
      .await
      .expect("insert");
    let inserted = recv(&mut watch).await;
    assert!(matches!(inserted.op, ChangeOp::Insert));
    assert_eq!(inserted.id, "w1");

    live
      .provider
      .update(
        &live.collection,
        "w1",
        json!({"id": "w1", "title": "second"}),
      )
      .await
      .expect("update");
    let updated = recv(&mut watch).await;
    assert!(matches!(updated.op, ChangeOp::Update));
    assert_eq!(updated.after.expect("after")["title"], json!("second"));

    live
      .provider
      .delete(&live.collection, "w1")
      .await
      .expect("delete");
    let deleted = recv(&mut watch).await;
    assert!(matches!(deleted.op, ChangeOp::Delete));
    assert_eq!(deleted.id, "w1");

    watch.stop().await.expect("clean stop");
    live
      .provider
      .drop_collection(&live.collection)
      .await
      .expect("drop scratch collection");
  }

  // The mode must follow what the deployment can actually do: a change
  // stream error means polling, a working change stream means streaming.
  #[tokio::test]
  async fn the_watch_mode_follows_the_deployment_change_stream_support() {
    let Some(live) = live().await else { return };
    live
      .provider
      .insert(&live.collection, json!({"id": "seed"}))
      .await
      .expect("seed");
    let mut watch = watch(&live.provider, WatchConfig::new(&live.collection))
      .await
      .expect("watch opens");

    let client = mongodb::Client::with_uri_str(&live.uri)
      .await
      .expect("a driver client for the topology probe");
    let collection = client
      .database(&live.database)
      .collection::<Document>(&live.collection);
    match collection.watch(None, None).await {
      Ok(stream) => {
        drop(stream);
        assert_eq!(
          watch.mode(),
          WatchMode::ChangeStream,
          "a deployment with change streams must be watched through them"
        );
      }
      Err(error) => {
        assert!(
          crate::providers::mongo::watch::is_stream_unsupported(&error),
          "the watch fell back for an unexpected reason: {error}"
        );
        assert_eq!(
          watch.mode(),
          WatchMode::Polling,
          "a deployment without change streams must fall back to polling"
        );
      }
    }
    watch.stop().await.expect("clean stop");
    live
      .provider
      .drop_collection(&live.collection)
      .await
      .expect("drop scratch collection");
  }
}
