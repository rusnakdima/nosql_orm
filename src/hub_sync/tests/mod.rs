// Unit tests for forge-sync: env parsing and masking, selection, the dry-run
// plan, the upsert path against JSON providers, and CLI parsing.
//
// Every env fixture is written into a fresh tempdir; no real `.env` file is
// ever read.

use super::cli::{format_report, parse_args, Invocation, SyncMode};
use super::env::{mask_uri, HubEnv};
use super::selection::{validate_channel, Selection, CHANNELS, SCHEMA_COLLECTIONS};
use super::sync::{apply, document_id, plan, upsert_document, SyncOptions, UpsertOutcome};
use crate::provider::Storage;
use crate::providers::json::JsonProvider;
use serde_json::{json, Value};
use tempfile::tempdir;

// The live-Mongo proof needs the mongo provider; the rest runs on JSON.
#[cfg(feature = "mongo")]
mod mongo;

async fn provider(dir: &tempfile::TempDir) -> JsonProvider {
  JsonProvider::new(dir.path()).await.expect("json provider")
}

fn strings(values: &[&str]) -> Vec<String> {
  values.iter().map(|value| value.to_string()).collect()
}

// A hub-shaped schema document: the store's metadata plus a payload.
fn schema_doc(app: &str, channel: &str, schema_id: &str, payload: Value) -> Value {
  json!({
    "id": format!("{app}::{channel}::{schema_id}"),
    "app_id": app,
    "channel": channel,
    "schema_id": schema_id,
    "payload": payload,
  })
}

// ── env parsing and masking ──────────────────────────────────────────────

#[test]
fn env_file_grammar_matches_the_app_env_grammar() {
  let text = "# the hub\r\nexport FORGE_HUB_URI=\"mongodb://alice:s3cret@127.0.0.1:27018/\"\r\nFORGE_HUB_DATABASE='Schemas'\r\nFORGE_DATA_URI=mongodb://ignored/\r\n";
  let env = HubEnv::parse(text).expect("env");
  assert_eq!(env.uri(), "mongodb://alice:s3cret@127.0.0.1:27018/");
  assert_eq!(env.database(), "Schemas");
}

#[test]
fn database_falls_back_to_the_uri_path() {
  let env = HubEnv::parse("FORGE_HUB_URI=mongodb://127.0.0.1:27018/Schemas\n").expect("env");
  assert_eq!(env.database(), "Schemas");

  let explicit =
    HubEnv::parse("FORGE_HUB_URI=mongodb://127.0.0.1:27018/Primary\nFORGE_HUB_DATABASE=Schemas\n")
      .expect("env");
  assert_eq!(explicit.database(), "Schemas");
}

#[test]
fn a_missing_uri_or_database_is_an_error_that_names_no_value() {
  let error =
    HubEnv::parse("FORGE_DATA_URI=mongodb://user:sekret@host/\n").expect_err("no hub uri");
  let message = error.to_string();
  assert!(message.contains("FORGE_HUB_URI"), "{message}");
  assert!(!message.contains("sekret"), "{message}");

  let error = HubEnv::parse("FORGE_HUB_URI=mongodb://host/\n").expect_err("no database");
  assert!(error.to_string().contains("FORGE_HUB_DATABASE"), "{error}");
}

#[test]
fn env_reads_a_temp_fixture_and_never_echoes_content() {
  let dir = tempdir().expect("tempdir");
  let path = dir.path().join("hub.env");
  std::fs::write(
    &path,
    "FORGE_HUB_URI=mongodb://alice:s3cret@127.0.0.1:27018/\nFORGE_HUB_DATABASE=Schemas\n",
  )
  .expect("write fixture");
  let env = HubEnv::read(&path).expect("read");
  assert_eq!(env.database(), "Schemas");
  assert_eq!(env.masked_uri(), "mongodb://alice:***@127.0.0.1:27018/");

  let missing = HubEnv::read(&dir.path().join("absent.env")).expect_err("missing file");
  assert!(missing.to_string().contains("absent.env"), "{missing}");
}

#[test]
fn masking_hides_passwords_and_secret_query_values() {
  assert_eq!(
    mask_uri("mongodb://alice:s3cret@127.0.0.1:27018/Schemas?authSource=admin"),
    "mongodb://alice:***@127.0.0.1:27018/Schemas?authSource=admin"
  );
  assert_eq!(
    mask_uri("mongodb://127.0.0.1:27018/"),
    "mongodb://127.0.0.1:27018/"
  );
  assert_eq!(
    mask_uri("mongodb+srv://token@cluster.example.com/"),
    "mongodb+srv://***@cluster.example.com/"
  );
  assert_eq!(
    mask_uri("mongodb://host/db?password=hunter2&apiKey=abc&authSource=admin"),
    "mongodb://host/db?password=***&apiKey=***&authSource=admin"
  );
}

#[test]
fn a_hub_env_never_prints_its_credentials() {
  let env = HubEnv::new("mongodb://alice:s3cret@127.0.0.1:27018/", "Schemas");
  let debug = format!("{:?}", env);
  assert!(!debug.contains("s3cret"), "{debug}");
  assert!(debug.contains("alice:***"), "{debug}");

  let scrubbed = env
    .mask_text("connection failed for mongodb://alice:s3cret@127.0.0.1:27018/ (password s3cret)");
  assert!(!scrubbed.contains("s3cret"), "{scrubbed}");
  assert!(scrubbed.contains("alice:***"), "{scrubbed}");
}

// ── selection ───────────────────────────────────────────────────────────

#[test]
fn all_and_app_select_different_documents() {
  let taskflow = json!({"id": "a", "app_id": "com.tcs.taskflow", "channel": "release"});
  let zenith = json!({"id": "b", "app_id": "com.tcs.zenithdb", "channel": "release"});
  let dev = json!({"id": "c", "app_id": "com.tcs.taskflow", "channel": "dev"});

  let all = Selection::All.filter("release");
  assert!(all.matches(&taskflow) && all.matches(&zenith) && !all.matches(&dev));

  let one = Selection::App("com.tcs.taskflow".to_string()).filter("release");
  assert!(one.matches(&taskflow) && !one.matches(&zenith) && !one.matches(&dev));
  assert_eq!(Selection::All.label(), "all apps");
}

#[test]
fn only_known_channels_are_accepted() {
  for channel in CHANNELS {
    validate_channel(channel).expect("known channel");
  }
  let error = validate_channel("prod").expect_err("unknown channel");
  assert!(error.to_string().contains("prod"), "{error}");
}

#[test]
fn the_collection_allow_list_is_the_schema_set() {
  for collection in [
    "manifest",
    "models",
    "screens",
    "workflows",
    "shells",
    "layouts",
    "widgets",
    "content_modules",
  ] {
    assert!(SCHEMA_COLLECTIONS.contains(&collection), "{collection}");
  }
  for collection in ["users", "sessions", "schema_commits", "provider_configs"] {
    assert!(!SCHEMA_COLLECTIONS.contains(&collection), "{collection}");
  }
}

// ── plan and upsert ─────────────────────────────────────────────────────

#[tokio::test]
async fn the_dry_run_plan_counts_without_writing() {
  let source_dir = tempdir().expect("source");
  let target_dir = tempdir().expect("target");
  let source = provider(&source_dir).await;
  let target = provider(&target_dir).await;

  let unchanged = schema_doc("app.one", "release", "home", json!(1));
  let changed_old = schema_doc("app.one", "release", "tasks", json!(0));
  source
    .insert(
      "screens",
      schema_doc("app.one", "release", "home", json!(1)),
    )
    .await
    .expect("insert home");
  source
    .insert(
      "screens",
      schema_doc("app.one", "release", "tasks", json!(1)),
    )
    .await
    .expect("insert tasks");
  source
    .insert(
      "screens",
      schema_doc("app.two", "release", "home", json!(1)),
    )
    .await
    .expect("insert app two");
  source
    .insert("screens", schema_doc("app.one", "dev", "draft", json!(1)))
    .await
    .expect("insert dev");
  source
    .insert("users", json!({"id": "u1", "email": "user@example.com"}))
    .await
    .expect("insert user");

  target
    .insert("screens", unchanged.clone())
    .await
    .expect("seed unchanged");
  target
    .insert("screens", changed_old.clone())
    .await
    .expect("seed changed");
  target
    .insert(
      "screens",
      schema_doc("target.only", "release", "extra", json!(1)),
    )
    .await
    .expect("seed target only");

  let selection = Selection::All;
  let options = SyncOptions::new("release", &selection);
  let planned = plan(&source, &target, &options).await.expect("plan");

  assert_eq!(planned.collections.len(), 1, "only screens is selected");
  let screens = &planned.collections[0];
  assert_eq!(screens.collection, "screens");
  assert_eq!(screens.insert, 1);
  assert_eq!(screens.update, 1);
  assert_eq!(screens.unchanged, 1);
  assert_eq!(planned.documents(), 3);
  let totals = planned.totals();
  assert_eq!((totals.insert, totals.update, totals.unchanged), (1, 1, 1));

  // A plan writes nothing.
  assert_eq!(
    target
      .find_by_id("screens", "app.one::release::tasks")
      .await
      .expect("read target"),
    Some(changed_old)
  );
}

#[tokio::test]
async fn apply_upserts_the_selection_and_never_deletes() {
  let source_dir = tempdir().expect("source");
  let target_dir = tempdir().expect("target");
  let source = provider(&source_dir).await;
  let target = provider(&target_dir).await;

  source
    .insert(
      "screens",
      schema_doc("app.one", "release", "home", json!(1)),
    )
    .await
    .expect("insert home");
  source
    .insert(
      "screens",
      schema_doc("app.one", "release", "tasks", json!(2)),
    )
    .await
    .expect("insert tasks");
  source
    .insert("screens", schema_doc("app.one", "dev", "draft", json!(1)))
    .await
    .expect("insert dev");
  source
    .insert("users", json!({"id": "u1", "email": "user@example.com"}))
    .await
    .expect("insert user");

  target
    .insert(
      "screens",
      schema_doc("app.one", "release", "tasks", json!(0)),
    )
    .await
    .expect("seed stale");
  target
    .insert(
      "screens",
      schema_doc("target.only", "release", "extra", json!(1)),
    )
    .await
    .expect("seed target only");
  target
    .insert("users", json!({"id": "u1", "email": "keep@example.com"}))
    .await
    .expect("seed user");

  let selection = Selection::All;
  let options = SyncOptions::new("release", &selection);
  let applied = apply(&source, &target, &options).await.expect("apply");
  let totals = applied.totals();
  assert_eq!((totals.insert, totals.update, totals.unchanged), (1, 1, 0));

  assert_eq!(
    target
      .find_by_id("screens", "app.one::release::home")
      .await
      .expect("home"),
    Some(schema_doc("app.one", "release", "home", json!(1)))
  );
  assert_eq!(
    target
      .find_by_id("screens", "app.one::release::tasks")
      .await
      .expect("tasks")
      .expect("tasks exists")["payload"],
    json!(2)
  );
  // Another channel, target-only content and other collections stay.
  assert!(target
    .find_by_id("screens", "app.one::dev::draft")
    .await
    .expect("dev draft")
    .is_none());
  assert!(target
    .find_by_id("screens", "target.only::release::extra")
    .await
    .expect("target only")
    .is_some());
  assert_eq!(
    target
      .find_by_id("users", "u1")
      .await
      .expect("user")
      .expect("user exists")["email"],
    json!("keep@example.com")
  );
  assert!(target.find_all("users").await.expect("users").len() == 1);

  // Re-applying converges to all-unchanged: the upsert is idempotent.
  let again = apply(&source, &target, &options)
    .await
    .expect("apply again");
  let totals = again.totals();
  assert_eq!((totals.insert, totals.update), (0, 0));
  assert_eq!(totals.unchanged, 2);
}

#[tokio::test]
async fn apply_one_app_only() {
  let source_dir = tempdir().expect("source");
  let target_dir = tempdir().expect("target");
  let source = provider(&source_dir).await;
  let target = provider(&target_dir).await;

  source
    .insert(
      "screens",
      schema_doc("app.one", "release", "home", json!(1)),
    )
    .await
    .expect("insert one");
  source
    .insert(
      "screens",
      schema_doc("app.two", "release", "home", json!(1)),
    )
    .await
    .expect("insert two");

  let selection = Selection::App("app.one".to_string());
  let options = SyncOptions::new("release", &selection);
  apply(&source, &target, &options).await.expect("apply");

  assert!(target
    .find_by_id("screens", "app.one::release::home")
    .await
    .expect("one")
    .is_some());
  assert!(target
    .find_by_id("screens", "app.two::release::home")
    .await
    .expect("two")
    .is_none());
}

#[tokio::test]
async fn upsert_path_reports_insert_update_unchanged() {
  let dir = tempdir().expect("tempdir");
  let target = provider(&dir).await;

  let doc = json!({"id": "a", "value": 1});
  assert_eq!(
    upsert_document(&target, "screens", &doc)
      .await
      .expect("insert"),
    UpsertOutcome::Inserted
  );
  assert_eq!(
    upsert_document(&target, "screens", &doc)
      .await
      .expect("same"),
    UpsertOutcome::Unchanged
  );
  assert_eq!(
    upsert_document(&target, "screens", &json!({"id": "a", "value": 2}))
      .await
      .expect("update"),
    UpsertOutcome::Updated
  );
  assert_eq!(
    target
      .find_by_id("screens", "a")
      .await
      .expect("read")
      .expect("stored doc")["value"],
    json!(2)
  );
}

#[tokio::test]
async fn a_document_without_a_string_id_is_refused() {
  let dir = tempdir().expect("tempdir");
  let target = provider(&dir).await;
  let error = upsert_document(&target, "screens", &json!({"title": "no id"}))
    .await
    .expect_err("no id");
  assert!(error.to_string().contains("screens"), "{error}");

  let error = document_id("screens", &json!({"id": 7})).expect_err("numeric id");
  assert!(error.to_string().contains("_id"), "{error}");
}

// ── CLI ────────────────────────────────────────────────────────────────

#[test]
fn cli_defaults_to_all_apps_and_dry_run() {
  let Invocation::Sync(args) = parse_args(&strings(&[
    "--from",
    "a.env",
    "--to",
    "b.env",
    "--channel",
    "release",
  ]))
  .expect("parse") else {
    panic!("expected sync invocation");
  };
  assert_eq!(args.selection, Selection::All);
  assert!(!args.apply);
  assert_eq!(args.channel, "release");
}

#[test]
fn cli_parses_app_selection_and_apply() {
  let Invocation::Sync(args) = parse_args(&strings(&[
    "--from",
    "a.env",
    "--to",
    "b.env",
    "--channel",
    "beta",
    "--app",
    "com.tcs.taskflow",
    "--apply",
  ]))
  .expect("parse") else {
    panic!("expected sync invocation");
  };
  assert_eq!(
    args.selection,
    Selection::App("com.tcs.taskflow".to_string())
  );
  assert!(args.apply);

  let Invocation::Sync(explicit_dry_run) = parse_args(&strings(&[
    "--from",
    "a.env",
    "--to",
    "b.env",
    "--channel",
    "release",
    "--all",
    "--dry-run",
  ]))
  .expect("parse") else {
    panic!("expected sync invocation");
  };
  assert_eq!(explicit_dry_run.selection, Selection::All);
  assert!(!explicit_dry_run.apply);
}

#[test]
fn cli_rejects_conflicts_and_missing_values() {
  let base = ["--from", "a.env", "--to", "b.env", "--channel", "release"];
  for (extra, expected) in [
    (vec!["--all", "--app", "x"], "--all and --app"),
    (vec!["--dry-run", "--apply"], "--dry-run and --apply"),
    (vec!["--bogus"], "unknown argument"),
  ] {
    let mut args = strings(&base);
    args.extend(strings(&extra));
    let error = parse_args(&args).expect_err("conflict");
    assert!(error.contains(expected), "{error}");
  }

  let error = parse_args(&strings(&["--from", "a.env", "--to", "b.env"])).expect_err("no channel");
  assert!(error.contains("--channel"), "{error}");
  let error = parse_args(&strings(&[
    "--from",
    "a.env",
    "--to",
    "b.env",
    "--channel",
    "prod",
  ]))
  .expect_err("bad channel");
  assert!(error.contains("prod"), "{error}");
  let error = parse_args(&strings(&[
    "--from",
    "a.env",
    "--to",
    "b.env",
    "--channel",
    "release",
    "--app",
  ]))
  .expect_err("missing app value");
  assert!(error.contains("--app"), "{error}");
  let error = parse_args(&strings(&["--from"])).expect_err("missing from value");
  assert!(error.contains("--from"), "{error}");
}

#[test]
fn cli_help_is_its_own_invocation() {
  assert_eq!(
    parse_args(&strings(&["--help"])).expect("help"),
    Invocation::Help
  );
  assert_eq!(
    parse_args(&strings(&["-h"])).expect("help"),
    Invocation::Help
  );
}

#[test]
fn the_report_masks_nothing_it_was_not_given_and_shows_the_counts() {
  let plan = super::sync::SyncPlan {
    collections: vec![
      super::sync::CollectionPlan {
        collection: "screens".to_string(),
        insert: 1,
        update: 2,
        unchanged: 3,
      },
      super::sync::CollectionPlan {
        collection: "models".to_string(),
        insert: 0,
        update: 0,
        unchanged: 4,
      },
    ],
  };
  let selection = Selection::All;
  let options = SyncOptions::new("release", &selection);
  let report = format_report(
    SyncMode::DryRun,
    "mongodb://alice:***@127.0.0.1:27018/ (database Schemas)",
    "mongodb://127.0.0.1:27018/ (database SchemasProbe)",
    &options,
    &plan,
  );
  assert!(report.contains("dry-run (no writes)"), "{report}");
  assert!(
    report.contains("channel: release, selection: all apps"),
    "{report}"
  );
  assert!(report.contains("screens"), "{report}");
  assert!(report.contains("insert 1"), "{report}");
  assert!(report.contains("unchanged 7 (10 documents)"), "{report}");
  assert!(!report.contains("s3cret"), "{report}");

  let applied = format_report(SyncMode::Apply, "from", "to", &options, &plan);
  assert!(applied.contains("forge-sync: apply"), "{applied}");
  assert!(applied.contains("inserted 1"), "{applied}");
}
