use crate::error::{OrmError, OrmResult};
use crate::query::Filter;
use serde_json::Value;

/// One entry of a delete payload's `cascade` option:
/// `{ "collection": "posts", "field": "author_id" }` deletes every row of
/// `posts` whose `author_id` equals the deleted row's id.
///
/// The list is data, not a compiled relation: a new cascade needs a new
/// payload, not a new chain. It only ever matches the root row's id - an
/// entry does not cascade further from the rows it removes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CascadeSpec {
  pub collection: String,
  pub field: String,
}

impl CascadeSpec {
  pub fn new(collection: impl Into<String>, field: impl Into<String>) -> Self {
    Self {
      collection: collection.into(),
      field: field.into(),
    }
  }

  /// Reads the whole option. Absent (`null`) means no cascade; an array is
  /// validated entry by entry. Anything else is an error, never a silent
  /// no-op: a mistyped cascade must not read as "nothing to do".
  pub fn parse(value: &Value) -> OrmResult<Vec<Self>> {
    match value {
      Value::Null => Ok(Vec::new()),
      Value::Array(entries) => entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
          Self::from_value(entry)
            .map_err(|problem| OrmError::InvalidInput(format!("cascade[{}]: {}", index, problem)))
        })
        .collect(),
      other => Err(OrmError::InvalidInput(format!(
        "cascade must be an array of {{collection, field}} objects, got {}",
        type_name(other)
      ))),
    }
  }

  /// One entry: an object with a non-empty string `collection` and
  /// `field`. Extra keys are ignored; both are trimmed.
  fn from_value(value: &Value) -> Result<Self, String> {
    let object = value
      .as_object()
      .ok_or_else(|| format!("expected an object, got {}", type_name(value)))?;
    let collection = required_string(object, "collection")?;
    let field = required_string(object, "field")?;
    Ok(Self { collection, field })
  }

  /// The filter this entry names for the deleted row's id. Built as a
  /// structured [`Filter`], so every provider binds it - no SQL is ever
  /// assembled from the payload strings.
  pub fn as_filter(&self, entity_id: &str) -> Filter {
    Filter::Eq(
      self.field.clone(),
      crate::cascade::helpers::cascade_value(entity_id),
    )
  }
}

fn required_string(object: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
  match object.get(key) {
    Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.trim().to_string()),
    Some(Value::String(_)) => Err(format!("'{}' must not be empty", key)),
    Some(other) => Err(format!(
      "'{}' must be a string, got {}",
      key,
      type_name(other)
    )),
    None => Err(format!("missing '{}'", key)),
  }
}

fn type_name(value: &Value) -> &'static str {
  match value {
    Value::Null => "null",
    Value::Bool(_) => "boolean",
    Value::Number(_) => "number",
    Value::String(_) => "string",
    Value::Array(_) => "array",
    Value::Object(_) => "object",
  }
}
