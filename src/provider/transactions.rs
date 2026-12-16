use crate::admin_types::TransactionId;
use crate::error::{OrmError, OrmResult};
use async_trait::async_trait;
use std::future::Future;

#[async_trait]
pub trait TransactionControl: Send + Sync + Clone + 'static {
  async fn begin_transaction(&self) -> OrmResult<TransactionId>;
  async fn commit_transaction(&self, id: TransactionId) -> OrmResult<()>;
  async fn rollback_transaction(&self, id: TransactionId) -> OrmResult<()>;
  async fn is_transaction_active(&self) -> OrmResult<bool>;

  // Closure helper around begin/commit/rollback: `f` runs inside a fresh
  // transaction, the result commits on Ok and the transaction rolls back on
  // Err. The closure's own error is what the caller sees; a failing commit
  // or rollback is reported alongside it, never swallowed.
  async fn transaction<T, F, Fut>(&self, f: F) -> OrmResult<T>
  where
    T: Send,
    F: FnOnce(TransactionId) -> Fut + Send,
    Fut: Future<Output = OrmResult<T>> + Send,
  {
    let tx = self.begin_transaction().await?;
    match f(tx.clone()).await {
      Ok(value) => match self.commit_transaction(tx.clone()).await {
        Ok(()) => Ok(value),
        Err(commit_err) => {
          let note = match self.rollback_transaction(tx).await {
            Ok(()) => "rolled back".to_string(),
            Err(rollback_err) => format!("rollback failed: {}", rollback_err),
          };
          Err(OrmError::Transaction(format!(
            "commit failed: {} ({})",
            commit_err, note
          )))
        }
      },
      Err(run_err) => {
        if let Err(rollback_err) = self.rollback_transaction(tx).await {
          return Err(OrmError::Transaction(format!(
            "{}; rollback also failed: {}",
            run_err, rollback_err
          )));
        }
        Err(run_err)
      }
    }
  }
}

// Savepoints are the nested-transaction primitive: a sub-operation gets its
// own undo point inside an active transaction and the transaction itself
// keeps going. The name is interpolated into SQL, so only identifier
// characters are accepted — `validate_savepoint_name` is the gate.
#[async_trait]
pub trait SavepointControl: TransactionControl {
  async fn savepoint(&self, name: &str) -> OrmResult<()>;
  async fn release_savepoint(&self, name: &str) -> OrmResult<()>;
  async fn rollback_to_savepoint(&self, name: &str) -> OrmResult<()>;

  // Runs `f` between SAVEPOINT and RELEASE; on Err it rolls back to the
  // savepoint and re-raises, leaving the outer transaction active.
  async fn savepoint_transaction<T, F, Fut>(&self, name: &str, f: F) -> OrmResult<T>
  where
    T: Send,
    F: FnOnce() -> Fut + Send,
    Fut: Future<Output = OrmResult<T>> + Send,
  {
    validate_savepoint_name(name)?;
    self.savepoint(name).await?;
    match f().await {
      Ok(value) => {
        self.release_savepoint(name).await?;
        Ok(value)
      }
      Err(run_err) => {
        if let Err(rollback_err) = self.rollback_to_savepoint(name).await {
          return Err(OrmError::Transaction(format!(
            "{}; rollback to savepoint {} also failed: {}",
            run_err, name, rollback_err
          )));
        }
        Err(run_err)
      }
    }
  }
}

// Savepoint names become SQL text: [A-Za-z_][A-Za-z0-9_] only.
pub fn validate_savepoint_name(name: &str) -> OrmResult<()> {
  let mut chars = name.chars();
  let valid_start = chars
    .next()
    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
  if !valid_start || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
    return Err(OrmError::InvalidInput(format!(
      "invalid savepoint name {:?}: must match [A-Za-z_][A-Za-z0-9_]*",
      name
    )));
  }
  Ok(())
}
