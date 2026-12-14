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
// (compare_values, generate_id now in kv_common)
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

pub(super) fn now_nanos() -> u128 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos())
    .unwrap_or(0)
}

// The shape InfluxDB's `/query` endpoint returns. `error` sits at the top
// level for a failed statement, and `series` is absent for a statement that
// selected nothing (or a DDL/DML statement).
#[derive(Debug, Deserialize)]
pub(super) struct InfluxResponse {
  #[serde(default)]
  pub(super) results: Vec<InfluxResult>,
  #[serde(default)]
  pub(super) error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct InfluxResult {
  #[serde(default)]
  pub(super) series: Vec<InfluxSeries>,
  #[serde(default)]
  pub(super) error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct InfluxSeries {
  #[serde(default)]
  pub(super) tags: HashMap<String, String>,
  #[serde(default)]
  pub(super) columns: Vec<String>,
  #[serde(default)]
  pub(super) values: Vec<Vec<Value>>,
}

pub(super) fn parse_response(body: &str) -> OrmResult<Vec<InfluxSeries>> {
  let parsed: InfluxResponse =
    serde_json::from_str(body).map_err(|e| OrmError::Serialization(e))?;

  if let Some(err) = parsed.error {
    return Err(OrmError::Query(err));
  }

  let mut series = Vec::new();
  for result in parsed.results {
    if let Some(err) = result.error {
      return Err(OrmError::Query(err));
    }
    series.extend(result.series);
  }
  Ok(series)
}

// Pull the `doc` field out of a `SELECT LAST(doc) ... GROUP BY id` result.
// Each series carries its id in `tags` and the JSON document as the single
// `last` value.
pub(super) fn docs_from_last_series(series: Vec<InfluxSeries>) -> OrmResult<Vec<Value>> {
  let mut docs = Vec::new();
  for s in series {
    let id = s.tags.get("id").cloned();
    let last_idx = s.columns.iter().position(|c| c == "last").unwrap_or(1);

    for row in &s.values {
      let Some(raw) = row.get(last_idx) else {
        continue;
      };
      let text = match raw {
        Value::String(t) => t.clone(),
        other => other.to_string(),
      };
      let mut doc: Value = serde_json::from_str(&text).map_err(|e| OrmError::Serialization(e))?;
      // The tag is authoritative for identity: a document written before an
      // `id` field existed still reads back under the right key.
      if let (Some(id), Some(obj)) = (id.as_ref(), doc.as_object_mut()) {
        obj.insert("id".to_string(), Value::String(id.clone()));
      }
      docs.push(doc);
    }
  }
  Ok(docs)
}
