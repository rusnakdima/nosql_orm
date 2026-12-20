// Pins for the one in-memory filter matcher: the semantics every provider
// that evaluates `Filter::matches` locally shares.
use super::*;
use serde_json::json;

fn parse(value: Value) -> Filter {
  Filter::from_json(&value).expect("the filter parses")
}

// An unset filter value is no filter: an empty form field must keep every
// row, including rows whose column is absent or null.
#[test]
fn eq_with_an_empty_value_matches_every_document() {
  let filter = parse(json!({"name": {"$eq": ""}}));
  assert!(filter.matches(&json!({"name": "meta-llama"})));
  assert!(filter.matches(&json!({"name": ""})));
  assert!(
    filter.matches(&json!({})),
    "a missing column is not filtered"
  );
  assert!(filter.matches(&json!({"name": null})));
}

#[test]
fn eq_with_a_value_still_matches_exactly() {
  let filter = parse(json!({"name": {"$eq": "meta"}}));
  assert!(filter.matches(&json!({"name": "meta"})));
  assert!(!filter.matches(&json!({"name": "meta-llama"})));
  assert!(!filter.matches(&json!({})));
}

// Containment is a literal, case-insensitive substring - the same meaning as
// the Mongo and SQL providers give `Contains`.
#[test]
fn contains_matches_a_case_insensitive_substring() {
  let filter = parse(json!({"name": {"$contains": "meta"}}));
  assert!(filter.matches(&json!({"name": "meta-llama"})));
  assert!(filter.matches(&json!({"name": "metadata"})));
  assert!(filter.matches(&json!({"name": "my_meta_store"})));
  assert!(filter.matches(&json!({"name": "meta"})));
  assert!(filter.matches(&json!({"name": "Meta"})), "case-insensitive");
  assert!(filter.matches(&json!({"name": "meta data"})));
  assert!(filter.matches(&json!({"name": "the meta."})));
  assert!(filter.matches(&json!({"name": "a/meta/b"})));
  assert!(!filter.matches(&json!({"name": "data"})));
  assert!(!filter.matches(&json!({})));
}

#[test]
fn contains_with_an_empty_value_matches_every_document() {
  let filter = parse(json!({"name": {"$contains": ""}}));
  assert!(filter.matches(&json!({"name": "anything"})));
  assert!(
    filter.matches(&json!({})),
    "no filter means no column requirement"
  );
}
