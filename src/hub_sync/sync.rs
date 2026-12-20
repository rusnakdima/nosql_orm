// Planning and applying a hub schema copy.
//
// Both directions work over the ordinary `Storage` contract, so the same code
// runs against MongoDB hubs and against JSON providers in tests. Documents are
// addressed by their `id` field - the provider-level name of MongoDB's `_id` -
// and are copied verbatim.

use super::selection::{validate_channel, Selection, SCHEMA_COLLECTIONS};
use crate::error::{OrmError, OrmResult};
use crate::provider::Storage;
use serde_json::Value;

// What to copy: one channel, and every app or one app.
#[derive(Debug, Clone, Copy)]
pub struct SyncOptions<'a> {
  pub channel: &'a str,
  pub selection: &'a Selection,
}

impl<'a> SyncOptions<'a> {
  pub fn new(channel: &'a str, selection: &'a Selection) -> Self {
    Self { channel, selection }
  }
}

// One collection's share of a sync: how many documents would be (or were)
// inserted, updated, and left untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectionPlan {
  pub collection: String,
  pub insert: usize,
  pub update: usize,
  pub unchanged: usize,
}

impl CollectionPlan {
  pub fn total(&self) -> usize {
    self.insert + self.update + self.unchanged
  }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPlan {
  pub collections: Vec<CollectionPlan>,
}

impl SyncPlan {
  pub fn totals(&self) -> PlanTotals {
    let mut totals = PlanTotals::default();
    for collection in &self.collections {
      totals.insert += collection.insert;
      totals.update += collection.update;
      totals.unchanged += collection.unchanged;
    }
    totals
  }

  pub fn documents(&self) -> usize {
    self.collections.iter().map(CollectionPlan::total).sum()
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanTotals {
  pub insert: usize,
  pub update: usize,
  pub unchanged: usize,
}

// What one document's copy did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
  Inserted,
  Updated,
  Unchanged,
}

// Read the selected documents from the source, one entry per non-empty
// collection.
async fn source_documents<S: Storage>(
  source: &S,
  options: &SyncOptions<'_>,
) -> OrmResult<Vec<(String, Vec<Value>)>> {
  validate_channel(options.channel)?;
  let filter = options.selection.filter(options.channel);
  let mut selected = Vec::new();
  for collection in SCHEMA_COLLECTIONS {
    let docs = source
      .find_many(collection, Some(&filter), None, None, Some("id"), true)
      .await?;
    if !docs.is_empty() {
      selected.push(((*collection).to_string(), docs));
    }
  }
  Ok(selected)
}

// The document's `_id`, as the Storage contract exposes it.
pub fn document_id(collection: &str, doc: &Value) -> OrmResult<String> {
  doc
    .get("id")
    .and_then(Value::as_str)
    .filter(|id| !id.is_empty())
    .map(str::to_string)
    .ok_or_else(|| {
      OrmError::Validation(format!(
        "{collection}: document has no string id (its _id cannot be addressed)"
      ))
    })
}

// Upsert one document by id: insert when the target lacks it, update when it
// differs, do nothing when it is already identical.
pub async fn upsert_document<T: Storage>(
  target: &T,
  collection: &str,
  doc: &Value,
) -> OrmResult<UpsertOutcome> {
  let id = document_id(collection, doc)?;
  match target.find_by_id(collection, &id).await? {
    Some(existing) if existing == *doc => Ok(UpsertOutcome::Unchanged),
    Some(_) => {
      target.update(collection, &id, doc.clone()).await?;
      Ok(UpsertOutcome::Updated)
    }
    None => {
      target.insert(collection, doc.clone()).await?;
      Ok(UpsertOutcome::Inserted)
    }
  }
}

// Compute what `apply` would do without writing anything.
pub async fn plan<S: Storage, T: Storage>(
  source: &S,
  target: &T,
  options: &SyncOptions<'_>,
) -> OrmResult<SyncPlan> {
  let mut sync_plan = SyncPlan::default();
  for (collection, docs) in source_documents(source, options).await? {
    let mut entry = CollectionPlan {
      collection: collection.clone(),
      ..CollectionPlan::default()
    };
    for doc in docs {
      let id = document_id(&collection, &doc)?;
      match target.find_by_id(&collection, &id).await? {
        None => entry.insert += 1,
        Some(existing) if existing == doc => entry.unchanged += 1,
        Some(_) => entry.update += 1,
      }
    }
    sync_plan.collections.push(entry);
  }
  Ok(sync_plan)
}

// Copy the selected documents, upserting by id. Nothing is ever deleted from
// the target: a document the source does not hold stays where it is.
pub async fn apply<S: Storage, T: Storage>(
  source: &S,
  target: &T,
  options: &SyncOptions<'_>,
) -> OrmResult<SyncPlan> {
  let mut sync_plan = SyncPlan::default();
  for (collection, docs) in source_documents(source, options).await? {
    let mut entry = CollectionPlan {
      collection: collection.clone(),
      ..CollectionPlan::default()
    };
    for doc in docs {
      match upsert_document(target, &collection, &doc).await? {
        UpsertOutcome::Inserted => entry.insert += 1,
        UpsertOutcome::Updated => entry.update += 1,
        UpsertOutcome::Unchanged => entry.unchanged += 1,
      }
    }
    sync_plan.collections.push(entry);
  }
  Ok(sync_plan)
}
