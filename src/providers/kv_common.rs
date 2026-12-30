// Shared helpers for key-value-style providers (Redis, etcd, InfluxDB).
//
// These providers store each document under a key/prefix and filter/sort/
// paginate in memory after the read, so the helpers are identical.

use crate::error::{OrmError, OrmResult};
use crate::query::Filter;
use crate::utils::{compare_values, generate_id};
use serde_json::Value;

// HTTP providers share URL normalization only. Keep each provider's
// option precedence, API keys and server errors at its own boundary.
#[cfg(any(feature = "couchdb", feature = "elasticsearch"))]
pub(super) fn parse_http_base(input: &str) -> (String, Option<(String, String)>) {
  let Ok(mut url) = reqwest::Url::parse(input) else {
    return (input.trim_end_matches('/').to_string(), None);
  };
  let creds = (!url.username().is_empty()).then(|| {
    (
      url.username().to_string(),
      url.password().unwrap_or_default().to_string(),
    )
  });
  let _ = url.set_username("");
  let _ = url.set_password(None);
  (url.as_str().trim_end_matches('/').to_string(), creds)
}

// One rule for collection names, shared by every file-backed provider: a
// name is a single path component. Kept deliberately strict (no `/` even for
// the tree provider, whose collections are directories) so a name can never
// traverse outside the provider's base directory.
pub fn validate_collection_name(name: &str) -> OrmResult<()> {
  if name.is_empty() {
    return Err(OrmError::InvalidInput(
      "Collection name cannot be empty".to_string(),
    ));
  }
  if name.len() > 255 {
    return Err(OrmError::InvalidInput(
      "Collection name exceeds maximum length of 255".to_string(),
    ));
  }
  if name.contains("..") || name.contains('/') || name.contains('\\') {
    return Err(OrmError::InvalidInput(
      "Collection name contains invalid characters (path traversal)".to_string(),
    ));
  }
  if name.starts_with('.') {
    return Err(OrmError::InvalidInput(
      "Collection name cannot start with a dot".to_string(),
    ));
  }
  Ok(())
}

// Class-shaped seam for the shared in-memory document operations. The free
// functions below stay as one-line wrappers so existing callers and public
// paths do not change (ADR 0048: expand, then migrate, then contract).
pub struct DocumentSelector;

impl DocumentSelector {
  pub fn document_id(doc: &Value) -> Option<String> {
    doc
      .get("id")
      .and_then(Value::as_str)
      .filter(|id| !id.is_empty())
      .map(str::to_string)
  }

  pub fn document_id_or_new(doc: &Value) -> String {
    document_id(doc).unwrap_or_else(generate_id)
  }

  pub fn select(
    documents: Vec<Value>,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> Vec<Value> {
    let mut results: Vec<Value> = documents
      .into_iter()
      .filter(|doc| filter.is_none_or(|f| f.matches(doc)))
      .collect();

    if let Some(field) = sort_by {
      results.sort_by(|a, b| {
        let ordering = compare_values(a.get(field), b.get(field));
        if sort_asc {
          ordering
        } else {
          ordering.reverse()
        }
      });
    }

    let skip = skip.unwrap_or(0) as usize;
    let take = limit.map_or(usize::MAX, |n| n as usize);
    results.into_iter().skip(skip).take(take).collect()
  }
}

pub fn document_id(doc: &Value) -> Option<String> {
  DocumentSelector::document_id(doc)
}

pub fn document_id_or_new(doc: &Value) -> String {
  DocumentSelector::document_id_or_new(doc)
}

pub fn select_documents(
  documents: Vec<Value>,
  filter: Option<&Filter>,
  skip: Option<u64>,
  limit: Option<u64>,
  sort_by: Option<&str>,
  sort_asc: bool,
) -> Vec<Value> {
  DocumentSelector::select(documents, filter, skip, limit, sort_by, sort_asc)
}

#[cfg(all(test, any(feature = "couchdb", feature = "elasticsearch")))]
pub(super) fn assert_http_cases(parse: impl Fn(&str) -> (String, Option<(String, String)>)) {
  for (input, base, credentials) in [
    ("", "", None),
    ("not a URL///", "not a URL", None),
    ("http://localhost:bad/", "http://localhost:bad", None),
    ("https://EXAMPLE.org///", "https://example.org", None),
    ("http://:ignored@localhost/", "http://localhost", None),
    (
      "https://user@localhost/чай/",
      "https://localhost/%D1%87%D0%B0%D0%B9",
      Some(("user", "")),
    ),
    (
      "http://user:p%40ss@[::1]:9200/path/?q=1#part",
      "http://[::1]:9200/path/?q=1#part",
      Some(("user", "p%40ss")),
    ),
  ] {
    let (actual, creds) = parse(input);
    assert_eq!(actual, base);
    assert_eq!(creds, credentials.map(|(u, p)| (u.into(), p.into())));
  }
}
