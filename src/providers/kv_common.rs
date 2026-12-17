// Shared helpers for key-value-style providers (Redis, etcd, InfluxDB).
//
// These providers store each document under a key/prefix and filter/sort/
// paginate in memory after the read, so the helpers are identical.

use crate::error::{OrmError, OrmResult};
use crate::query::Filter;
use crate::utils::{compare_values, generate_id};
use serde_json::Value;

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
