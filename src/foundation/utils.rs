use crate::error::{OrmError, OrmResult};
use serde_json::Value;
use uuid::Uuid;

pub trait DocumentExt {
  fn inject_collection(self, collection: &str) -> Self;
  fn get_collection(&self) -> Option<&str>;
}

impl DocumentExt for Value {
  fn inject_collection(mut self, collection: &str) -> Self {
    if let Some(obj) = self.as_object_mut() {
      obj.insert(
        "_collection".to_string(),
        Value::String(collection.to_string()),
      );
    }
    self
  }

  fn get_collection(&self) -> Option<&str> {
    self.get("_collection").and_then(|v| v.as_str())
  }
}

// The id a document is addressed by: `id` as a plain string, or the hex of a
// BSON ObjectId that MongoProvider normalised from `_id` into extended JSON
// (`{"$oid": "<hex>"}`). One reader, so no caller silently drops such a doc.
pub fn get_document_id(doc: &Value) -> Option<&str> {
  let id = doc.get("id")?;
  id.as_str()
    .or_else(|| id.get("$oid").and_then(|oid| oid.as_str()))
}

pub fn get_document_id_string(doc: &Value) -> OrmResult<String> {
  get_document_id(doc)
    .map(String::from)
    .ok_or_else(|| OrmError::Validation("Missing or invalid 'id' field".to_string()))
}

pub fn generate_id() -> String {
  Uuid::new_v4().to_string()
}

pub fn short_id() -> String {
  Uuid::new_v4().to_string().replace('-', "")[..8].to_string()
}

// Order two record timestamps. RFC3339 strings are compared as instants (their
// offsets and fractional digits may differ), everything else falls back to the
// plain value ordering.
pub fn compare_timestamps(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
  if let (Some(Value::String(a)), Some(Value::String(b))) = (a, b) {
    if let (Ok(a), Ok(b)) = (
      chrono::DateTime::parse_from_rfc3339(a),
      chrono::DateTime::parse_from_rfc3339(b),
    ) {
      return a.cmp(&b);
    }
  }
  compare_values(a, b)
}

pub fn compare_values(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
  use std::cmp::Ordering;
  match (a, b) {
    (Some(Value::Number(n1)), Some(Value::Number(n2))) => n1
      .as_f64()
      .unwrap_or(0.0)
      .partial_cmp(&n2.as_f64().unwrap_or(0.0))
      .unwrap_or(Ordering::Equal),
    (Some(Value::String(s1)), Some(Value::String(s2))) => s1.cmp(s2),
    (Some(_), None) => Ordering::Greater,
    (None, Some(_)) => Ordering::Less,
    _ => Ordering::Equal,
  }
}

// Shared helper: validate a collection name is non-empty.
pub fn validate_collection_simple(collection: &str) -> crate::error::OrmResult<()> {
  if collection.is_empty() {
    return Err(crate::error::OrmError::InvalidInput(
      "Collection name cannot be empty".to_string(),
    ));
  }
  Ok(())
}

// Shared helper: classify a JSON value's kind as a static string.
pub fn value_kind(value: &serde_json::Value) -> &'static str {
  match value {
    serde_json::Value::Null => "null",
    serde_json::Value::Bool(_) => "boolean",
    serde_json::Value::Number(_) => "number",
    serde_json::Value::String(_) => "string",
    serde_json::Value::Array(_) => "array",
    serde_json::Value::Object(_) => "object",
  }
}

// The one patch rule for every provider: `$inc` adds to numeric fields,
// every other key is a shallow merge. Providers that can express it natively
// (MongoDB) translate the operators; the rest apply this helper.
pub fn apply_patch(mut base: serde_json::Value, patch: serde_json::Value) -> serde_json::Value {
  if let (serde_json::Value::Object(ref mut target), serde_json::Value::Object(updates)) =
    (&mut base, patch)
  {
    if let Some(inc_ops) = updates.get("$inc").and_then(|v| v.as_object()) {
      for (field, delta) in inc_ops {
        if let (Some(current), Some(delta_num)) = (target.get(field), delta.as_i64()) {
          if let Some(new_val) = current.as_i64().map(|c| c + delta_num) {
            target.insert(field.clone(), serde_json::json!(new_val));
          } else if let Some(new_val) = current.as_f64().map(|c| c + delta_num as f64) {
            target.insert(field.clone(), serde_json::json!(new_val));
          }
        }
      }
    }
    for (key, value) in updates {
      if key != "$inc" {
        target.insert(key, value);
      }
    }
  }
  base
}
