// Live-MongoDB proof of forge-sync: real hub documents, temp env files, and
// the guarantees the CLI makes - upsert by _id, channel and app scoping,
// dry-run writes nothing, apply is idempotent, and non-schema collections are
// never touched.
//
// A live deployment is optional: when nothing listens on the hub address
// these tests return early instead of failing the suite (the same guard the
// Mongo provider's own live tests use). The JSON-provider tests cover the
// logic offline.

use super::super::env::HubEnv;
use super::super::selection::Selection;
use super::super::sync::{apply, plan, SyncOptions};
use super::schema_doc;
use crate::provider::{AdminCommands, Storage};
use crate::providers::mongo::MongoProvider;
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;

const LIVE_URI_ENV: &str = "NOSQL_ORM_MONGO_URI";
const DEFAULT_LIVE_URI: &str = "mongodb://127.0.0.1:27018";

// Every collection the fixture writes; all are dropped again at the end.
const FIXTURE_COLLECTIONS: &[&str] = &[
  "manifest",
  "models",
  "screens",
  "workflows",
  "content_modules",
  "users",
  "provider_configs",
  "schema_commits",
];

struct Live {
  source: MongoProvider,
  target: MongoProvider,
}

impl Live {
  async fn cleanup(&self) {
    for collection in FIXTURE_COLLECTIONS {
      let _ = self.source.drop_collection(collection).await;
      let _ = self.target.drop_collection(collection).await;
    }
  }
}

async fn connect(uri: &str, database: &str) -> Option<MongoProvider> {
  let provider = tokio::time::timeout(
    Duration::from_secs(3),
    MongoProvider::connect(uri, database),
  )
  .await
  .ok()?
  .ok()?;
  match tokio::time::timeout(Duration::from_secs(3), provider.health_check()).await {
    Ok(Ok(true)) => Some(provider),
    _ => None,
  }
}

fn write_env(dir: &Path, name: &str, uri: &str, database: &str) -> std::path::PathBuf {
  let path = dir.join(name);
  std::fs::write(
    &path,
    format!("FORGE_HUB_URI={uri}\nFORGE_HUB_DATABASE={database}\n"),
  )
  .expect("write env fixture");
  path
}

// Two hubs reached through temp env files, exactly the way the CLI reads
// them; each run gets its own pair of databases.
async fn live() -> Option<Live> {
  let uri = std::env::var(LIVE_URI_ENV).unwrap_or_else(|_| DEFAULT_LIVE_URI.to_string());
  let suffix = uuid::Uuid::new_v4().simple();
  let dir = tempdir().expect("tempdir");
  let source_env = HubEnv::read(&write_env(
    dir.path(),
    "dev.env",
    &uri,
    &format!("nosql_orm_sync_src_{suffix}"),
  ))
  .expect("source env");
  let target_env = HubEnv::read(&write_env(
    dir.path(),
    "prod.env",
    &uri,
    &format!("nosql_orm_sync_dst_{suffix}"),
  ))
  .expect("target env");
  Some(Live {
    source: connect(source_env.uri(), source_env.database()).await?,
    target: connect(target_env.uri(), target_env.database()).await?,
  })
}

#[tokio::test]
async fn a_live_hub_copy_upserts_by_id_scopes_and_leaves_other_collections_alone() {
  let Some(live) = live().await else {
    return;
  };
  let source = &live.source;
  let target = &live.target;

  // Source hub: two apps in release, a dev draft, a model, a content module,
  // and the non-schema collections that must never move.
  let home = schema_doc(
    "app.one",
    "release",
    "home",
    serde_json::json!({"title": "Home"}),
  );
  let tasks = schema_doc(
    "app.one",
    "release",
    "tasks",
    serde_json::json!({"title": "Tasks"}),
  );
  let other = schema_doc(
    "app.two",
    "release",
    "home",
    serde_json::json!({"title": "Other"}),
  );
  let draft = schema_doc(
    "app.one",
    "dev",
    "draft",
    serde_json::json!({"title": "Draft"}),
  );
  let model = schema_doc(
    "app.one",
    "release",
    "thing",
    serde_json::json!({"kind": "model"}),
  );
  let module = schema_doc(
    "com.tcs.forge",
    "release",
    "appearance",
    serde_json::json!({"id": "appearance"}),
  );
  for (collection, doc) in [
    ("screens", &home),
    ("screens", &tasks),
    ("screens", &other),
    ("screens", &draft),
    ("models", &model),
    ("content_modules", &module),
  ] {
    source
      .insert(collection, doc.clone())
      .await
      .expect("seed source");
  }

  // Target hub: a stale copy of one document, its own extra document, and a
  // user record that a sync must never replace.
  let stale = schema_doc(
    "app.one",
    "release",
    "tasks",
    serde_json::json!({"title": "Stale"}),
  );
  target
    .insert("screens", stale.clone())
    .await
    .expect("seed stale");
  target
    .insert(
      "screens",
      schema_doc("target.only", "release", "extra", serde_json::json!(1)),
    )
    .await
    .expect("seed target only");
  target
    .insert(
      "users",
      serde_json::json!({"id": "u1", "email": "keep@example.com"}),
    )
    .await
    .expect("seed target user");

  source
    .insert(
      "users",
      serde_json::json!({"id": "u1", "email": "source@example.com"}),
    )
    .await
    .expect("seed source user");
  source
    .insert(
      "provider_configs",
      serde_json::json!({"id": "cfg", "uri": "mongodb://alice:s3cret@host/"}),
    )
    .await
    .expect("seed provider config");
  source
    .insert(
      "schema_commits",
      serde_json::json!({"id": "c1", "app_id": "app.one", "channel": "release"}),
    )
    .await
    .expect("seed commit");

  // Dry run: the plan counts against the target and writes nothing.
  let all = Selection::All;
  let options = SyncOptions::new("release", &all);
  let planned = plan(source, target, &options).await.expect("plan");
  let totals = planned.totals();
  assert_eq!(
    (totals.insert, totals.update, totals.unchanged),
    (4, 1, 0),
    "{planned:?}"
  );
  assert_eq!(
    target
      .find_by_id("screens", "app.one::release::tasks")
      .await
      .expect("read stale"),
    Some(stale),
    "a dry run must not touch the target"
  );
  assert!(target
    .find_by_id("screens", "app.one::release::home")
    .await
    .expect("read home")
    .is_none());

  // Apply: upsert by _id, copy the schema documents, never the rest.
  let applied = apply(source, target, &options).await.expect("apply");
  let totals = applied.totals();
  assert_eq!(
    (totals.insert, totals.update, totals.unchanged),
    (4, 1, 0),
    "{applied:?}"
  );
  for (collection, doc) in [
    ("screens", &home),
    ("screens", &tasks),
    ("screens", &other),
    ("models", &model),
    ("content_modules", &module),
  ] {
    let id = doc["id"].as_str().expect("id");
    assert_eq!(
      target
        .find_by_id(collection, id)
        .await
        .expect("read target"),
      Some(doc.clone()),
      "{collection}/{id}"
    );
  }
  // One document per _id: the stale copy was replaced, not duplicated.
  assert_eq!(target.find_all("screens").await.expect("screens").len(), 4);
  // The dev-channel draft was never selected.
  assert!(target
    .find_by_id("screens", "app.one::dev::draft")
    .await
    .expect("read draft")
    .is_none());
  // The target's own release document stays: nothing is ever deleted.
  assert!(target
    .find_by_id("screens", "target.only::release::extra")
    .await
    .expect("read target only")
    .is_some());
  // Non-schema collections were neither read nor written.
  let users = target.find_all("users").await.expect("users");
  assert_eq!(users.len(), 1, "{users:?}");
  assert_eq!(users[0]["email"], serde_json::json!("keep@example.com"));
  assert!(target
    .find_all("provider_configs")
    .await
    .expect("provider configs")
    .is_empty());
  assert!(target
    .find_all("schema_commits")
    .await
    .expect("commits")
    .is_empty());

  // Applying again converges to all-unchanged: the upsert is idempotent.
  let again = apply(source, target, &options).await.expect("apply again");
  let totals = again.totals();
  assert_eq!(
    (totals.insert, totals.update, totals.unchanged),
    (0, 0, 5),
    "{again:?}"
  );

  // App scoping: only app.one's release documents are selected or written.
  source
    .insert(
      "screens",
      schema_doc("app.two", "release", "new", serde_json::json!(1)),
    )
    .await
    .expect("seed app.two");
  let one = Selection::App("app.one".to_string());
  let options = SyncOptions::new("release", &one);
  let scoped = apply(source, target, &options).await.expect("scoped apply");
  let totals = scoped.totals();
  assert_eq!(
    (totals.insert, totals.update, totals.unchanged),
    (0, 0, 3),
    "{scoped:?}"
  );
  assert!(target
    .find_by_id("screens", "app.two::release::new")
    .await
    .expect("read app.two")
    .is_none());

  live.cleanup().await;
}
