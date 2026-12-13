// Single-document JSON path API (M24): the JsonDocumentStore doors.

use nosql_orm::document::JsonDocumentStore;
use nosql_orm::error::OrmError;
use serde_json::{json, Value};

fn scratch(_tag: &str) -> tempfile::TempDir {
  tempfile::TempDir::new().expect("tempdir")
}

#[test]
fn write_then_read_round_trips_a_value_document() {
  let dir = scratch("roundtrip");
  let path = dir.path().join("registry.json");
  let doc = json!({ "apps": [{ "app_id": "com.tcs.demo" }], "version": 3 });
  JsonDocumentStore::write(&path, &doc).expect("write");
  assert_eq!(JsonDocumentStore::read::<Value>(&path).expect("read"), doc);
}

#[test]
fn write_creates_missing_parents_and_leaves_no_temp() {
  let dir = scratch("parents");
  let path = dir.path().join("nested").join("deep").join("entity.json");
  JsonDocumentStore::write(&path, &json!({ "id": "e1" })).expect("write creates parents");
  assert!(JsonDocumentStore::exists(&path));
  assert!(!dir
    .path()
    .join("nested")
    .join("deep")
    .join(".entity.json.tmp")
    .exists());
}

#[test]
fn read_of_a_missing_file_is_not_found_not_a_default() {
  let dir = scratch("absent");
  let path = dir.path().join("absent.json");
  let err = JsonDocumentStore::read::<Value>(&path).expect_err("missing file refuses");
  assert!(
    matches!(&err, OrmError::NotFound(at) if at.contains("absent.json")),
    "NotFound names the path: {err:?}"
  );
  assert_eq!(
    JsonDocumentStore::read_if_present::<Value>(&path).expect("absent door"),
    None
  );
}

#[test]
fn malformed_json_is_a_serialization_error_on_both_doors() {
  let dir = scratch("broken");
  let path = dir.path().join("broken.json");
  std::fs::write(&path, "{not json").expect("seed broken file");
  assert!(matches!(
    JsonDocumentStore::read::<Value>(&path),
    Err(OrmError::Serialization(_))
  ));
  assert!(matches!(
    JsonDocumentStore::read_if_present::<Value>(&path),
    Err(OrmError::Serialization(_))
  ));
}

#[test]
fn overwrite_replaces_and_delete_reports_what_it_did() {
  let dir = scratch("delete");
  let path = dir.path().join("doc.json");
  JsonDocumentStore::write(&path, &json!({ "v": 1 })).expect("first write");
  JsonDocumentStore::write(&path, &json!({ "v": 2 })).expect("overwrite");
  assert_eq!(
    JsonDocumentStore::read::<Value>(&path).expect("read back"),
    json!({ "v": 2 })
  );
  assert!(JsonDocumentStore::delete(&path).expect("delete present"));
  assert!(!JsonDocumentStore::exists(&path));
  assert!(!JsonDocumentStore::delete(&path).expect("delete absent is false"));
}
