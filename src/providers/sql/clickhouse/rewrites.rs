// ClickHouse provider on the official `clickhouse` HTTP crate.
//
// ClickHouse speaks SQL over HTTP without prepared statements, so the crate
// binds `?` placeholders client-side and every statement here goes through
// `Query::bind`. Rows come back as one `JSON` document (meta + data), which
// is parsed into the JSON objects the shared `Storage` body expects.
//
// ClickHouse is not a row store with transactions: UPDATE is a mutation,
// indexes are skip indexes, and there is no interactive transaction. The
// translations below say so in code instead of pretending otherwise.

use crate::error::{OrmError, OrmResult};
use serde::Serialize;
use serde_json::Value;

// `http://user:secret@host:8123/db` → (url without userinfo, user, password).
pub(super) fn split_userinfo(url: &str) -> (String, Option<String>, Option<String>) {
  let scheme_end = match url.find("://") {
    Some(index) => index + 3,
    None => return (url.to_string(), None, None),
  };
  let authority_end = url[scheme_end..]
    .find(['/', '?'])
    .map(|index| scheme_end + index)
    .unwrap_or(url.len());
  let authority = &url[scheme_end..authority_end];
  let at = match authority.rfind('@') {
    Some(index) => index,
    None => return (url.to_string(), None, None),
  };

  let userinfo = &authority[..at];
  let (user, password) = match userinfo.split_once(':') {
    Some((user, password)) => (Some(user.to_string()), Some(password.to_string())),
    None => (Some(userinfo.to_string()), None),
  };

  let mut clean = String::with_capacity(url.len());
  clean.push_str(&url[..scheme_end]);
  clean.push_str(&authority[at + 1..]);
  clean.push_str(&url[authority_end..]);
  (clean, user, password)
}

// BackendKind encodes the database as a single path segment. Sending it as
// an HTTP path would ask ClickHouse for a table. Keep custom endpoints intact.
pub(super) fn split_database(url: &str) -> (&str, Option<&str>) {
  let Some((host, database)) = url
    .split_once("://")
    .and_then(|(_, authority)| authority.split_once('/'))
  else {
    return (url, None);
  };
  if host.is_empty()
    || host.contains(['?', '#'])
    || database.is_empty()
    || database.contains(['/', '?', '#'])
  {
    return (url, None);
  }
  (&url[..url.len() - database.len() - 1], Some(database))
}

// The crate's binder treats every `?` it finds as a parameter slot, even one
// inside an inlined string literal, so a literal `?` is doubled to `??` —
// the crate's own escape for a literal question mark.
pub(super) fn escape_literal_question_marks(sql: &str) -> String {
  let mut out = String::with_capacity(sql.len());
  let mut in_string = false;
  let mut chars = sql.chars().peekable();
  while let Some(ch) = chars.next() {
    if !in_string {
      if ch == '\'' {
        in_string = true;
      }
      out.push(ch);
      continue;
    }
    if ch == '\'' {
      match chars.peek() {
        Some(&'\'') => {
          out.push('\'');
          out.push('\'');
          chars.next();
        }
        _ => {
          in_string = false;
          out.push(ch);
        }
      }
      continue;
    }
    if ch == '?' {
      out.push_str("??");
    } else {
      out.push(ch);
    }
  }
  out
}

// A parameter in the shape the client-side binder wants: a JSON string would
// be written with double quotes, which ClickHouse reads as an identifier.
pub(super) struct ChParam<'a>(pub(super) &'a Value);

impl Serialize for ChParam<'_> {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    match self.0 {
      Value::Null => serializer.serialize_none(),
      Value::Bool(b) => serializer.serialize_bool(*b),
      Value::Number(n) => {
        if let Some(i) = n.as_i64() {
          serializer.serialize_i64(i)
        } else if let Some(u) = n.as_u64() {
          serializer.serialize_u64(u)
        } else if let Some(f) = n.as_f64() {
          serializer.serialize_f64(f)
        } else {
          serializer.serialize_str(&n.to_string())
        }
      }
      Value::String(s) => serializer.serialize_str(s),
      other => serializer.serialize_str(&serde_json::to_string(other).unwrap_or_default()),
    }
  }
}

// ClickHouse's `JSON` format carries `meta` (ordered column names) and
// `data` (row objects, or arrays when a compact variant is used).
pub(super) fn parse_json_document(body: &[u8]) -> OrmResult<(Vec<String>, Vec<Value>)> {
  let text = std::str::from_utf8(body)
    .map_err(|e| OrmError::Query(format!("ClickHouse response is not UTF-8: {}", e)))?;
  let parsed: Value = serde_json::from_str(text)
    .map_err(|e| OrmError::Query(format!("ClickHouse response is not JSON: {}", e)))?;

  let names: Vec<String> = parsed
    .get("meta")
    .and_then(Value::as_array)
    .map(|columns| {
      columns
        .iter()
        .filter_map(|column| {
          column
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
        })
        .collect()
    })
    .unwrap_or_default();

  let data = match parsed.get("data").and_then(Value::as_array) {
    Some(data) => data,
    None => return Ok((names, Vec::new())),
  };

  let mut rows = Vec::with_capacity(data.len());
  for entry in data {
    match entry.as_object() {
      Some(_) if names.is_empty() => rows.push(entry.clone()),
      Some(object) => {
        let mut map = serde_json::Map::new();
        for name in &names {
          map.insert(
            name.clone(),
            object.get(name).cloned().unwrap_or(Value::Null),
          );
        }
        rows.push(Value::Object(map));
      }
      None => match entry.as_array() {
        Some(values) => {
          let mut map = serde_json::Map::new();
          for (index, name) in names.iter().enumerate() {
            map.insert(
              name.clone(),
              values.get(index).cloned().unwrap_or(Value::Null),
            );
          }
          rows.push(Value::Object(map));
        }
        None => rows.push(entry.clone()),
      },
    }
  }
  Ok((names, rows))
}

// `UPDATE t SET … WHERE …` is a mutation in ClickHouse: `ALTER TABLE`
// with `UPDATE` where the `SET` keyword sits.
pub(super) fn rewrite_update(sql: &str) -> Option<String> {
  let trimmed = sql.trim_start();
  let rest = trimmed.strip_prefix("UPDATE ")?;
  let set_at = rest.find(" SET ")?;
  let table = &rest[..set_at];
  let tail = &rest[set_at + " SET ".len()..];
  Some(format!("ALTER TABLE {} UPDATE {}", table, tail))
}

// `CREATE [UNIQUE] INDEX name ON table (cols)` → a skip index. ClickHouse
// skip indexes are not unique, so a UNIQUE request is refused instead of
// silently downgraded.
pub(super) fn rewrite_create_index(sql: &str) -> OrmResult<Option<String>> {
  let trimmed = sql.trim_start();
  let rest = match trimmed.strip_prefix("CREATE ") {
    Some(rest) => rest,
    None => return Ok(None),
  };
  let (rest, unique) = match rest.strip_prefix("UNIQUE ") {
    Some(rest) => (rest, true),
    None => (rest, false),
  };
  let rest = match rest.strip_prefix("INDEX ") {
    Some(rest) => rest,
    None => return Ok(None),
  };
  let on_at = match rest.find(" ON ") {
    Some(index) => index,
    None => return Ok(None),
  };
  let name = &rest[..on_at];
  let after = &rest[on_at + 4..];
  let open = match after.find(" (") {
    Some(index) => index,
    None => return Ok(None),
  };
  let table = &after[..open];
  let columns = after[open..].trim();

  if unique {
    return Err(OrmError::NotSupported(
      "ClickHouse skip indexes are not unique; a UNIQUE index cannot be created".to_string(),
    ));
  }

  Ok(Some(format!(
    "ALTER TABLE {} ADD INDEX {} {} TYPE minmax GRANULARITY 1",
    table, name, columns
  )))
}

// `DROP INDEX name ON table` (MySQL shape) → `ALTER TABLE … DROP INDEX`.
pub(super) fn rewrite_drop_index(sql: &str) -> Option<String> {
  let rest = sql.trim_start().strip_prefix("DROP INDEX ")?;
  let on_at = rest.find(" ON ")?;
  let name = &rest[..on_at];
  let table = &rest[on_at + 4..];
  Some(format!("ALTER TABLE {} DROP INDEX {}", table, name))
}

// The shared DDL is `CREATE TABLE x (id TEXT PRIMARY KEY)`. ClickHouse needs
// a table engine and has no TEXT/PRIMARY KEY column constraint, so the
// statement is translated: the SQL types become ClickHouse types and the
// table gets a MergeTree engine.
pub(super) fn rewrite_create_table(sql: &str) -> Option<String> {
  let rest = sql.trim_start().strip_prefix("CREATE TABLE ")?;
  let (if_not_exists, rest) = match rest.strip_prefix("IF NOT EXISTS ") {
    Some(tail) => ("IF NOT EXISTS ", tail),
    None => ("", rest),
  };
  let open = rest.find(" (")?;
  let table = &rest[..open];
  // A native ENGINE clause can include more parentheses (e.g. tuple()).
  // Leave its columns, engine and ordering untouched.
  for tail in rest.split(')').skip(1) {
    let tail = tail.trim_start();
    if tail
      .get(..6)
      .is_some_and(|word| word.eq_ignore_ascii_case("ENGINE"))
    {
      let engine = tail[6..].trim_start().trim_start_matches('=').trim();
      return engine
        .eq_ignore_ascii_case("MergeTree")
        .then(|| format!("{} ORDER BY tuple()", sql.trim_end()));
    }
  }
  let close = rest.rfind(')')?;
  if close < open {
    return None;
  }
  let columns = map_column_types(&rest[open + 2..close]);
  Some(format!(
    "CREATE TABLE {}{} ({}) ENGINE = MergeTree ORDER BY tuple()",
    if_not_exists,
    table,
    columns.trim()
  ))
}

pub(super) fn map_column_types(columns: &str) -> String {
  let conversions = [
    ("VARCHAR", "String"),
    ("TEXT", "String"),
    ("JSON", "String"),
    ("BIGINT", "Int64"),
    ("INTEGER", "Int32"),
    ("BOOLEAN", "UInt8"),
    ("TIMESTAMP", "DateTime"),
    ("DATETIME", "DateTime"),
    ("DOUBLE", "Float64"),
    ("FLOAT", "Float64"),
    ("PRIMARY KEY", ""),
  ];
  let mut out = columns.to_string();
  for (from, to) in conversions {
    out = crate::providers::sql::utils::replace_word(&out, from, to);
  }
  out
}

pub(super) fn translate_statement(sql: &str) -> OrmResult<String> {
  if let Some(translated) = rewrite_update(sql) {
    return Ok(translated);
  }
  if let Some(translated) = rewrite_create_index(sql)? {
    return Ok(translated);
  }
  if let Some(translated) = rewrite_drop_index(sql) {
    return Ok(translated);
  }
  if let Some(translated) = rewrite_create_table(sql) {
    return Ok(translated);
  }
  Ok(sql.to_string())
}

// The table and the optional WHERE of a DELETE/UPDATE, so the rows it
// touches can be counted before the write runs.
pub(super) fn mutation_target(sql: &str) -> Option<(String, Option<String>)> {
  let trimmed = sql.trim_start();
  if let Some(rest) = trimmed.strip_prefix("DELETE FROM ") {
    return match rest.find(" WHERE ") {
      Some(index) => Some((
        rest[..index].to_string(),
        Some(rest[index + " WHERE ".len()..].to_string()),
      )),
      None => Some((rest.to_string(), None)),
    };
  }
  if let Some(rest) = trimmed.strip_prefix("UPDATE ") {
    let set_at = rest.find(" SET ")?;
    let table = rest[..set_at].to_string();
    let after_set = &rest[set_at + " SET ".len()..];
    let condition = after_set
      .find(" WHERE ")
      .map(|index| after_set[index + " WHERE ".len()..].to_string());
    return Some((table, condition));
  }
  None
}

pub(super) fn is_insert_statement(sql: &str) -> bool {
  sql
    .trim_start()
    .get(..7)
    .is_some_and(|head| head.eq_ignore_ascii_case("INSERT "))
}
