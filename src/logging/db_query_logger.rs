use crate::error::OrmResult;
use crate::logging::LoggingStrategy;
use crate::provider::Storage;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Clone)]
struct LogEntry {
  level: String,
  operation: String,
  collection: String,
  document_id: Option<String>,
  duration_ms: u64,
  success: bool,
  error: Option<String>,
  filter_summary: Option<String>,
  result_count: usize,
}

// Persists query logs into any `Storage` (generic, not bound to one provider).
//
// When the stored log count exceeds `max_logs`, the oldest entries are
// removed so exactly `retention_count` remain.
#[derive(Clone)]
pub struct DbQueryLogger<P: Storage> {
  inner: Arc<P>,
  collection_name: String,
  enabled: Arc<RwLock<bool>>,
  max_logs: usize,
  retention_count: usize,
}

impl<P: Storage> DbQueryLogger<P> {
  pub fn new(inner: P) -> Self {
    Self {
      inner: Arc::new(inner),
      collection_name: "query_logs".to_string(),
      enabled: Arc::new(RwLock::new(true)),
      max_logs: 10000,
      retention_count: 1000,
    }
  }

  pub fn with_collection_name(mut self, name: &str) -> Self {
    self.collection_name = name.to_string();
    self
  }

  pub fn with_max_logs(mut self, max: usize) -> Self {
    self.max_logs = max;
    self
  }

  pub fn with_retention_count(mut self, count: usize) -> Self {
    self.retention_count = count;
    self
  }

  pub async fn enable(&self) {
    *self.enabled.write().await = true;
  }

  pub async fn disable(&self) {
    *self.enabled.write().await = false;
  }

  pub async fn is_enabled(&self) -> bool {
    *self.enabled.read().await
  }

  async fn insert_log(&self, log_entry: Value) -> OrmResult<()> {
    if !self.is_enabled().await {
      return Ok(());
    }
    self.inner.insert(&self.collection_name, log_entry).await?;
    self.trim_logs_if_needed().await
  }

  async fn trim_logs_if_needed(&self) -> OrmResult<()> {
    let count = self.inner.count(&self.collection_name, None).await? as usize;
    if count <= self.max_logs {
      return Ok(());
    }

    // Keep the newest `retention_count` entries: sort oldest first by
    // timestamp (id breaks ties) and delete the excess.
    let keep = self.retention_count.min(self.max_logs);
    let mut logs = self.inner.find_all(&self.collection_name).await?;
    logs.sort_by(|a, b| {
      let key = |v: &Value| {
        (
          v.get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
          v.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        )
      };
      key(a).cmp(&key(b))
    });

    for log in logs.iter().take(count - keep) {
      if let Some(id) = log.get("id").and_then(Value::as_str) {
        self.inner.delete(&self.collection_name, id).await?;
      }
    }
    Ok(())
  }

  fn build_log_entry(&self, entry: LogEntry) -> Value {
    let doc_id = entry.document_id.map(Value::String).unwrap_or(Value::Null);
    let err = entry.error.map(Value::String).unwrap_or(Value::Null);

    let mut value = serde_json::json!({
        "id": Uuid::new_v4().to_string(),
        "timestamp": Utc::now().to_rfc3339(),
        "level": entry.level,
        "operation": entry.operation,
        "collection": entry.collection,
        "document_id": doc_id,
        "duration_ms": entry.duration_ms,
        "success": entry.success,
        "error": err,
        "result_count": entry.result_count as i64
    });

    if let Some(fs) = entry.filter_summary {
      value["filter_summary"] = Value::String(fs);
    }

    value
  }
}

#[async_trait]
impl<P: Storage> LoggingStrategy for DbQueryLogger<P> {
  async fn log_start(&self, operation: &str, collection: &str) {
    tracing::debug!(
      target: "nosql_orm::logging",
      "{} collection={} - starting",
      operation,
      collection
    );
  }

  async fn log_complete(&self, operation: &str, collection: &str, duration_ms: u64, success: bool) {
    tracing::debug!(
      target: "nosql_orm::logging",
      "{} collection={} duration={}ms success={}",
      operation,
      collection,
      duration_ms,
      success
    );

    let level = if success { "INFO" } else { "ERROR" }.to_string();
    let log_entry = self.build_log_entry(LogEntry {
      level,
      operation: operation.to_string(),
      collection: collection.to_string(),
      document_id: None,
      duration_ms,
      success,
      error: None,
      filter_summary: None,
      result_count: 0,
    });
    if let Err(error) = self.insert_log(log_entry).await {
      tracing::error!(target: "nosql_orm::logging", "failed to persist query log: {}", error);
    }
  }

  async fn log_error(&self, operation: &str, collection: &str, error: &str) {
    tracing::error!(
      target: "nosql_orm::logging",
      "{} collection={} ERROR: {}",
      operation,
      collection,
      error
    );

    let log_entry = self.build_log_entry(LogEntry {
      level: "ERROR".to_string(),
      operation: operation.to_string(),
      collection: collection.to_string(),
      document_id: None,
      duration_ms: 0,
      success: false,
      error: Some(error.to_string()),
      filter_summary: None,
      result_count: 0,
    });
    if let Err(persist_error) = self.insert_log(log_entry).await {
      tracing::error!(target: "nosql_orm::logging", "failed to persist query log: {}", persist_error);
    }
  }
}
