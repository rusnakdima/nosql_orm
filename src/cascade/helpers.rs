use std::collections::HashSet;

#[derive(Clone, Copy)]
pub enum CascadeAction {
  SoftDelete,
  Restore,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct CascadeEntityRef {
  pub id: String,
  pub collection: String,
}

impl CascadeEntityRef {
  pub fn new(id: &str, collection: &str) -> Self {
    Self {
      id: id.to_string(),
      collection: collection.to_string(),
    }
  }
}

pub fn cascade_value(entity_id: &str) -> serde_json::Value {
  serde_json::Value::String(entity_id.to_string())
}

// The visit key for cascade bookkeeping: an entity is (collection, id), so
// the same id in two collections is two different entities. Plain ids would
// treat the second one as already processed and skip it.
pub fn cascade_key(collection: &str, id: &str) -> String {
  format!("{}::{}", collection, id)
}

pub fn insert_cascade_id(
  deleted_ids: &mut HashSet<String>,
  to_process: &mut Vec<CascadeEntityRef>,
  id: &str,
  collection: &str,
) {
  if deleted_ids.insert(cascade_key(collection, id)) {
    to_process.push(CascadeEntityRef::new(id, collection));
  }
}
