use super::line_protocol::quote_measurement;
use super::provider::InfluxDbProvider;
use super::response::parse_response;
use crate::providers::kv_common;
// InfluxDB provider — a native time-series backend (feature `influxdb`).
//
// InfluxDB is a time-series store, not a document store, so the mapping is:
//
//   * collection  -> measurement
//   * document id -> tag `id` (tags are indexed, so `WHERE id='..'` is cheap)
//   * document    -> field `doc`, the whole document as one JSON string
//
// Keeping the document in a single string field avoids InfluxDB's field-type
// conflicts (a field is typed once per measurement) and lets a document carry
// arbitrary nested JSON. Filtering, sorting and pagination therefore happen
// in memory after the read, exactly as `RedisProvider` and `EtcdProvider`
// do it.
//
// The one real mismatch with a document store: InfluxDB has no unique key, so
// writing the same id twice APPENDS a second point instead of replacing it.
// Every read therefore goes through `LAST(doc) ... GROUP BY id`, which keeps
// the newest point per id and makes a document store's "one row per id" hold
// again. `count` uses the same dedup so it agrees with `find_many`.
//
// Because there is no unique constraint, `insert` and `update` check
// existence first. That check-then-write is not atomic — etcd's `Txn`
// compare was — so a concurrent writer can still slip a duplicate in. It is
// documented rather than papered over.

use crate::error::{OrmError, OrmResult};
use crate::provider::{
  AdminCommands, CollectionSchema, ConnectionHealth, RawResult, TransactionControl, TransactionId,
};
// (compare_values, generate_id now in kv_common)
use async_trait::async_trait;
use influxdb::ReadQuery;
use serde_json::Value;

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

#[async_trait]
impl AdminCommands for InfluxDbProvider {
  // InfluxQL is a real query language, so raw statements are passed through
  // and the response shape mapped onto `RawResult`.
  async fn execute_raw(&self, sql: &str, _params: Vec<Value>) -> OrmResult<RawResult> {
    let body = self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB query failed: {}", e)))?;
    let series = parse_response(&body)?;

    if series.is_empty() {
      // A DDL/DML statement selects nothing: no columns, no rows.
      return Ok(RawResult {
        columns: vec![],
        rows: vec![],
        affected_rows: 0,
        last_insert_id: None,
      });
    }

    // `GROUP BY` emits one series per tag set, so rows are gathered from
    // every series — reading only the first would silently drop all but one
    // group. All series of one statement share the same column shape.
    let columns = series[0].columns.clone();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for s in &series {
      rows.extend(s.values.iter().cloned());
    }
    let affected_rows = rows.len() as u64;

    Ok(RawResult {
      columns,
      rows,
      affected_rows,
      last_insert_id: None,
    })
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    // A measurement is created by its first write, so there is nothing to
    // create up front — validating the name is the useful part.
    crate::utils::validate_collection_simple(collection)
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    crate::utils::validate_collection_simple(collection)?;
    let sql = format!("DROP MEASUREMENT {}", quote_measurement(collection));
    // POST, which InfluxDB requires for DROP (a GET is read-only).
    self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB DROP failed: {}", e)))?;
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    crate::utils::validate_collection_simple(from)?;
    crate::utils::validate_collection_simple(to)?;

    // InfluxDB has no RENAME, so copy then drop. The copy reuses the same
    // write path, which re-stamps each point with a fresh timestamp.
    let documents = self.read_all(from).await?;
    for doc in &documents {
      let Some(id) = kv_common::document_id(doc) else {
        continue;
      };
      self.write_doc(to, &id, doc).await?;
    }

    self.drop_collection(from).await
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    let (_build, version) = self
      .client
      .ping()
      .await
      .map_err(|e| OrmError::Connection(format!("InfluxDB ping failed: {}", e)))?;
    Ok(version)
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    let started = std::time::Instant::now();
    match self.client.ping().await {
      Ok((_build, version)) => Ok(ConnectionHealth {
        healthy: true,
        latency_ms: Some(started.elapsed().as_millis() as u64),
        server_version: Some(version),
        connected_at: None,
        pool_stats: None,
      }),
      Err(e) => {
        tracing::warn!("InfluxDB health check failed: {}", e);
        Ok(ConnectionHealth {
          healthy: false,
          latency_ms: None,
          server_version: None,
          connected_at: None,
          pool_stats: None,
        })
      }
    }
  }
}

// InfluxDB has no transaction spanning requests — every write is applied on
// arrival — so there is nothing to begin, commit or roll back.
#[async_trait]
impl TransactionControl for InfluxDbProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    Err(OrmError::NotSupported(
      "the InfluxDB provider has no transaction session".to_string(),
    ))
  }

  async fn commit_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the InfluxDB provider has no transaction session".to_string(),
    ))
  }

  async fn rollback_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the InfluxDB provider has no transaction session".to_string(),
    ))
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(false)
  }
}
