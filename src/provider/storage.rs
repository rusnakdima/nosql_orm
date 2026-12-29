use super::capabilities::{Capability, ProviderCapabilities};
use crate::admin_types::IndexInfo;
use crate::batch::BatchResult;
use crate::error::{OrmError, OrmResult};
use crate::events::watch::ChangeFeed;
use crate::nosql_index::NosqlIndex;
use crate::query::Filter;
use async_trait::async_trait;
use futures::stream::{self, Stream, StreamExt};
use serde_json::Value;
use std::pin::Pin;

// Absent-collection contract: a collection that does not exist yet reads as
// empty (`find_by_id` → None, `find_many` → [], `count` → 0). A single-row
// write against a missing row returns `NotFound` (or `false` for delete);
// bulk `update_many`/`delete_many` return 0 where the provider can detect the
// absence (the SQL backends surface their missing-table error instead).
#[async_trait]
pub trait Storage: Send + Sync + Clone + 'static {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value>;

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>>;

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>>;

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value>;

  /// Compare the original row and update it atomically, or refuse the operation.
  async fn update_if_unchanged(
    &self,
    _collection: &str,
    _id: &str,
    _expected: &Value,
    _doc: Value,
  ) -> OrmResult<Value> {
    Err(OrmError::NotSupported("Conditional row updates".into()))
  }

  async fn delete_if_unchanged(
    &self,
    _collection: &str,
    _id: &str,
    _expected: &Value,
  ) -> OrmResult<bool> {
    Err(OrmError::NotSupported("Conditional row deletes".into()))
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value>;

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool>;

  // `None` matches every document in the collection on every provider
  // (the SQL `DELETE` without `WHERE`), and the returned count is how many
  // were removed. At the repository layer prefer `delete_all()` or an
  // explicit filter: a `None` here is a wipe, not a no-op.
  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize>;

  // `None` updates every document, the same match-all contract as
  // `delete_many`.
  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize>;

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64>;

  async fn exists(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self
      .find_by_id(collection, id)
      .await
      .map(|opt| opt.is_some())
  }

  async fn find_all(&self, collection: &str) -> OrmResult<Vec<Value>> {
    self
      .find_many(collection, None, None, None, None, true)
      .await
  }

  // Full-text search across the given fields, best match first.
  //
  // The default implementation analyses and ranks in memory so every
  // provider answers the same way; a provider with a native index (`$text`,
  // `tsvector`, FTS5) overrides this. Fields are weighted equally here —
  // use `search_ranked` when one field should outrank another.
  async fn search(&self, collection: &str, fields: &[&str], query: &str) -> OrmResult<Vec<Value>> {
    let weighted: Vec<(&str, f64)> = fields.iter().map(|f| (*f, 1.0)).collect();
    let hits = self.search_ranked(collection, &weighted, query).await?;
    Ok(hits.into_iter().map(|(doc, _)| doc).collect())
  }

  // The scored form of `search`: the same matching, but each field carries a
  // weight and results come back `(document, score)` best-first. A score of
  // zero never appears — a document matching no term is not a result.
  async fn search_ranked(
    &self,
    collection: &str,
    fields: &[(&str, f64)],
    query: &str,
  ) -> OrmResult<Vec<(Value, f64)>> {
    let docs = self.find_all(collection).await?;
    let analyzer = crate::search::SimpleAnalyzer::new();
    Ok(
      crate::search::rank_documents(docs, fields, query, &analyzer)
        .into_iter()
        .map(|hit| (hit.document, hit.score))
        .collect(),
    )
  }

  // As `search_ranked`, but with a caller-supplied analyzer — stemming off,
  // a different stop-list, or a real implementation behind the trait.
  async fn search_with_analyzer(
    &self,
    collection: &str,
    fields: &[(&str, f64)],
    query: &str,
    analyzer: &dyn crate::search::Analyzer,
  ) -> OrmResult<Vec<(Value, f64)>> {
    let docs = self.find_all(collection).await?;
    Ok(
      crate::search::rank_documents(docs, fields, query, analyzer)
        .into_iter()
        .map(|hit| (hit.document, hit.score))
        .collect(),
    )
  }

  // Stream results lazily. Default implementation collects all and streams;
  // providers can override for native cursor support.
  fn find_stream(
    &self,
    collection: &str,
    filter: Option<Filter>,
  ) -> Pin<Box<dyn Stream<Item = OrmResult<Value>> + Send>> {
    let provider = self.clone();
    let collection = collection.to_string();
    let filter = filter.clone();
    Box::pin(
      stream::once(async move {
        match provider
          .find_many(&collection, filter.as_ref(), None, None, None, true)
          .await
        {
          Ok(docs) => docs.into_iter().map(Ok).collect::<Vec<_>>(),
          Err(e) => vec![Err(e)],
        }
      })
      .flat_map(stream::iter),
    )
  }

  async fn find_all_typed<T: serde::de::DeserializeOwned + Send>(
    &self,
    collection: &str,
  ) -> OrmResult<Vec<T>> {
    let values = self.find_all(collection).await?;
    values
      .into_iter()
      .map(|v| serde_json::from_value(v).map_err(OrmError::Serialization))
      .collect()
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()>;

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()>;

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>>;

  async fn index_exists(&self, collection: &str, index_name: &str) -> OrmResult<bool> {
    let indexes = self.list_indexes(collection).await?;
    Ok(indexes.iter().any(|i| i.name == index_name))
  }

  async fn aggregate(&self, _collection: &str, _pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    Err(OrmError::NotSupported(
      "aggregate not implemented".to_string(),
    ))
  }

  async fn health_check(&self) -> OrmResult<bool> {
    Ok(true)
  }

  async fn insert_many(&self, collection: &str, docs: Vec<Value>) -> OrmResult<usize> {
    let mut count = 0;
    for doc in docs {
      self.insert(collection, doc).await?;
      count += 1;
    }
    Ok(count)
  }

  // Per-row variant of `insert_many`: every row is attempted, failures are
  // collected with their index into `docs` instead of aborting the batch.
  // A provider-level failure (connection gone) still returns Err.
  async fn insert_many_detailed(
    &self,
    collection: &str,
    docs: Vec<Value>,
  ) -> OrmResult<BatchResult> {
    let mut result = BatchResult::default();
    for (index, doc) in docs.into_iter().enumerate() {
      match self.insert(collection, doc).await {
        Ok(_) => result.succeeded += 1,
        Err(err) => result.failed.push((index, err)),
      }
    }
    Ok(result)
  }

  // Chunked `insert_many_detailed`: rows are attempted in batches of
  // `batch_size`, and the merged result keeps indices into the original
  // `docs` order. A chunk-level (provider) error stops the run and is
  // returned as Err; rows already written stay written.
  async fn insert_many_chunked(
    &self,
    collection: &str,
    docs: Vec<Value>,
    batch_size: usize,
  ) -> OrmResult<BatchResult> {
    if batch_size == 0 {
      return Err(OrmError::InvalidInput(
        "batch_size must be greater than 0".to_string(),
      ));
    }
    let mut result = BatchResult::default();
    for (chunk_index, chunk) in docs.chunks(batch_size).enumerate() {
      let chunk_result = self
        .insert_many_detailed(collection, chunk.to_vec())
        .await?;
      result.absorb(chunk_result, chunk_index * batch_size);
    }
    Ok(result)
  }

  // Open a provider-native change feed for a collection: the ongoing
  // insert/update/delete events of one collection, as they happen. `Ok(None)`
  // means this provider or its deployment cannot stream changes (a standalone
  // MongoDB, a file store); callers then poll instead - `events::watch` makes
  // that choice for them. The default is no stream.
  async fn open_change_feed(&self, _collection: &str) -> OrmResult<Option<ChangeFeed>> {
    Ok(None)
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
  }

  fn supports(&self, capability: Capability) -> bool {
    self.capabilities().supports(capability)
  }
}
