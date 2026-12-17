// Write-buffer transactions: a generic wrapper that queues mutations in
// memory and applies them on commit.
//
// This is the one implementation behind `MongoTxStorage` and
// `RedisTxStorage` (which are compatibility aliases). It implements
// `TransactionControl`, so it composes with the same `transaction()` helper
// as a native provider.
//
// Honest limits:
// - Reads inside a transaction go to the inner store and do not see pending
//   writes (there is no read-your-writes overlay).
// - A commit applies the queue in order; if one operation fails, the
//   operations already applied stay applied (the inner store has no
//   transaction to roll back to).

use crate::admin_types::TransactionId;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{IndexInfo, Storage, TransactionControl};
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
enum PendingOp {
  Insert(String, Value),
  Update(String, String, Value),
  Patch(String, String, Value),
  Delete(String, String),
  UpdateMany(String, Option<Filter>, Value),
  DeleteMany(String, Option<Filter>),
}

type BufferState = Option<(TransactionId, Vec<PendingOp>)>;

#[derive(Clone)]
pub struct WriteBufferStorage<P: Storage> {
  inner: P,
  tx_state: Arc<Mutex<BufferState>>,
}

impl<P: Storage> WriteBufferStorage<P> {
  pub fn new(inner: P) -> Self {
    Self {
      inner,
      tx_state: Arc::new(Mutex::new(None)),
    }
  }

  // The inner provider, for reads outside the buffer's control.
  pub fn inner(&self) -> &P {
    &self.inner
  }

  fn queue(&self, op: PendingOp) -> Option<()> {
    let mut state = self.tx_state.lock().expect("lock poisoned");
    let (_, ops) = state.as_mut()?;
    ops.push(op);
    Some(())
  }

  async fn apply(&self, op: PendingOp) -> OrmResult<()> {
    match op {
      PendingOp::Insert(collection, doc) => {
        self.inner.insert(&collection, doc).await?;
      }
      PendingOp::Update(collection, id, doc) => {
        self.inner.update(&collection, &id, doc).await?;
      }
      PendingOp::Patch(collection, id, patch) => {
        self.inner.patch(&collection, &id, patch).await?;
      }
      PendingOp::Delete(collection, id) => {
        self.inner.delete(&collection, &id).await?;
      }
      PendingOp::UpdateMany(collection, filter, updates) => {
        self
          .inner
          .update_many(&collection, filter, updates)
          .await
          .map(|_| ())?;
      }
      PendingOp::DeleteMany(collection, filter) => {
        self
          .inner
          .delete_many(&collection, filter)
          .await
          .map(|_| ())?;
      }
    }
    Ok(())
  }
}

#[async_trait]
impl<P: Storage> TransactionControl for WriteBufferStorage<P> {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    let mut state = self.tx_state.lock().expect("lock poisoned");
    if state.is_some() {
      return Err(OrmError::Transaction(
        "A transaction is already active".to_string(),
      ));
    }
    let id = TransactionId::new(uuid::Uuid::new_v4().to_string());
    *state = Some((id.clone(), Vec::new()));
    Ok(id)
  }

  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let ops = {
      let mut state = self.tx_state.lock().expect("lock poisoned");
      match state.as_ref() {
        Some((active_id, _)) if active_id == &id => {}
        Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
        None => return Err(OrmError::Transaction("No active transaction".to_string())),
      }
      // Take the queue before applying so a failed commit does not leave a
      // half-applied transaction open for a retry that would replay it.
      state.take().map(|(_, ops)| ops).unwrap_or_default()
    };
    for op in ops {
      self.apply(op).await?;
    }
    Ok(())
  }

  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()> {
    let mut state = self.tx_state.lock().expect("lock poisoned");
    match state.as_ref() {
      Some((active_id, _)) if active_id == &id => {}
      Some(_) => return Err(OrmError::Transaction("Transaction ID mismatch".to_string())),
      None => return Err(OrmError::Transaction("No active transaction".to_string())),
    }
    *state = None;
    Ok(())
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(self.tx_state.lock().expect("lock poisoned").is_some())
  }
}

#[async_trait]
impl<P: Storage> Storage for WriteBufferStorage<P> {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    if self
      .queue(PendingOp::Insert(collection.to_string(), doc.clone()))
      .is_some()
    {
      return Ok(doc);
    }
    self.inner.insert(collection, doc).await
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.inner.find_by_id(collection, id).await
  }

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    self
      .inner
      .find_many(collection, filter, skip, limit, sort_by, sort_asc)
      .await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    if self
      .queue(PendingOp::Update(
        collection.to_string(),
        id.to_string(),
        doc.clone(),
      ))
      .is_some()
    {
      return Ok(doc);
    }
    self.inner.update(collection, id, doc).await
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    if self
      .queue(PendingOp::Patch(
        collection.to_string(),
        id.to_string(),
        patch.clone(),
      ))
      .is_some()
    {
      return Ok(patch);
    }
    self.inner.patch(collection, id, patch).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    if self
      .queue(PendingOp::Delete(collection.to_string(), id.to_string()))
      .is_some()
    {
      return Ok(true);
    }
    self.inner.delete(collection, id).await
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    if self
      .queue(PendingOp::DeleteMany(
        collection.to_string(),
        filter.clone(),
      ))
      .is_some()
    {
      return Ok(0);
    }
    self.inner.delete_many(collection, filter).await
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    if self
      .queue(PendingOp::UpdateMany(
        collection.to_string(),
        filter.clone(),
        updates.clone(),
      ))
      .is_some()
    {
      return Ok(0);
    }
    self.inner.update_many(collection, filter, updates).await
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self.inner.count(collection, filter).await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    self.inner.create_index(collection, index).await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    self.inner.drop_index(collection, index_name).await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Storage::list_indexes(&self.inner, collection).await
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    self.inner.aggregate(collection, pipeline).await
  }

  async fn insert_many(&self, collection: &str, docs: Vec<Value>) -> OrmResult<usize> {
    let mut count = 0;
    for doc in docs {
      self.insert(collection, doc).await?;
      count += 1;
    }
    Ok(count)
  }
}
