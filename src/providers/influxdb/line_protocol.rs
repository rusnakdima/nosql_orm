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

// (compare_values, generate_id now in kv_common)

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

pub(super) fn quote_measurement(name: &str) -> String {
  format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

// InfluxQL string literals escape `\` and `'`.
pub(super) fn quote_literal(value: &str) -> String {
  format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

// Line-protocol escaping.
//
// The `influxdb` crate escapes `"` in tag values (its `SLASHES` regex
// includes it), but InfluxDB does not unescape that: the quote is stored
// with a literal backslash in front, so a later `WHERE id='a"b'` never
// matches. Measured against InfluxDB 1.8 — a tag written as `a\"b` reads
// back as `a\"b`, while `a"b` reads back as `a"b`.
//
// So tag values escape exactly `\`, `,`, `=` and space, and nothing else.
pub(super) fn escape_tag(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for ch in s.chars() {
    match ch {
      '\\' | ',' | '=' | ' ' => {
        out.push('\\');
        out.push(ch);
      }
      _ => out.push(ch),
    }
  }
  out
}

// Measurement names escape `\`, `,` and space.
pub(super) fn escape_measurement(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for ch in s.chars() {
    match ch {
      '\\' | ',' | ' ' => {
        out.push('\\');
        out.push(ch);
      }
      _ => out.push(ch),
    }
  }
  out
}

// A field string value is double-quoted, with `\` and `"` escaped inside.
pub(super) fn escape_field_string(s: &str) -> String {
  let mut out = String::with_capacity(s.len() + 2);
  out.push('"');
  for ch in s.chars() {
    match ch {
      '\\' | '"' => {
        out.push('\\');
        out.push(ch);
      }
      _ => out.push(ch),
    }
  }
  out.push('"');
  out
}

// A ready-to-send line-protocol batch. Implementing `Query` directly is what
// buys the correct tag escaping above; the crate's `WriteQuery` cannot be
// told to leave `"` alone.
pub(super) struct LineProtocol(pub(super) String);

impl influxdb::Query for LineProtocol {
  fn build(&self) -> Result<influxdb::ValidQuery, influxdb::Error> {
    Ok(influxdb::ValidQuery::from(self.0.clone()))
  }

  fn build_with_opts(&self, _use_v2: bool) -> Result<influxdb::ValidQuery, influxdb::Error> {
    Ok(influxdb::ValidQuery::from(self.0.clone()))
  }

  fn get_type(&self) -> influxdb::QueryType {
    influxdb::QueryType::WriteQuery("ns".to_string())
  }
}

// Collection names must be non-empty; anything else is safe because every
// use goes through `quote_measurement`/`quote_literal`.
