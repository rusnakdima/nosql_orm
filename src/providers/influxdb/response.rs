use crate::error::{OrmError, OrmResult};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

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
