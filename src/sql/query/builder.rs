use crate::error::{OrmError, OrmResult};
use crate::sql::types::SqlDialect;

#[derive(Clone)]
pub struct SqlQueryBuilder {
  dialect: SqlDialect,
}

impl SqlQueryBuilder {
  pub fn new(dialect: SqlDialect) -> Self {
    Self { dialect }
  }

  pub fn dialect(&self) -> SqlDialect {
    self.dialect
  }

  // Builds `col = placeholder` clauses with the values as bound parameters.
  // The placeholders are numbered from 0 in clause order; a caller that adds
  // more parameters after these (the WHERE of an UPDATE) starts numbering at
  // `params.len()`.
  pub fn build_set_clause(
    &self,
    doc: &serde_json::Value,
    exclude_fields: &[&str],
  ) -> OrmResult<(Vec<String>, Vec<serde_json::Value>)> {
    let obj = doc
      .as_object()
      .ok_or_else(|| OrmError::Internal("Document must be an object".to_string()))?;

    let mut params = Vec::new();
    let mut clauses = Vec::new();
    for (k, v) in obj {
      if exclude_fields.contains(&k.as_str()) {
        continue;
      }
      let placeholder = self.dialect.parameter_placeholder(params.len());
      params.push(v.clone());
      clauses.push(format!(
        "{} = {}",
        self.dialect.quote_identifier(k),
        placeholder
      ));
    }

    if clauses.is_empty() {
      return Err(OrmError::InvalidInput(
        "Document has no fields to set".to_string(),
      ));
    }

    Ok((clauses, params))
  }

  pub fn value_to_sql(&self, value: &serde_json::Value) -> String {
    match value {
      serde_json::Value::Null => "NULL".to_string(),
      serde_json::Value::Bool(b) => {
        if *b {
          "TRUE".to_string()
        } else {
          "FALSE".to_string()
        }
      }
      serde_json::Value::Number(n) => n.to_string(),
      serde_json::Value::String(s) => {
        format!("'{}'", self.escape_string_literal(s))
      }
      serde_json::Value::Array(arr) => {
        let items = arr
          .iter()
          .map(|v| self.value_to_sql(v))
          .collect::<Vec<_>>()
          .join(", ");
        format!("({})", items)
      }
      serde_json::Value::Object(_) => {
        // A JSON object must stay valid JSON when it becomes text (the old
        // `{k: v}` form was unparseable). Writes bind the value directly;
        // this literal form is for display/explain paths only.
        let json = serde_json::to_string(value).unwrap_or_default();
        format!("'{}'", self.escape_string_literal(&json))
      }
    }
  }

  // Writes values that are not bound parameters (INSERT/SET clauses). MySQL
  // treats a backslash inside a string literal as an escape, so it must be
  // doubled there; PostgreSQL and SQLite use standard-conforming strings,
  // where a backslash is literal and only the quote needs doubling. The bound
  // filter path (filter_to_sql_params) is the remaining place free of literal
  // interpolation; INSERT/SET should move to bound columns next.
  pub fn escape_string_literal(&self, value: &str) -> String {
    match self.dialect {
      SqlDialect::MySQL => {
        let mut escaped = String::with_capacity(value.len());
        for ch in value.chars() {
          match ch {
            '\'' => escaped.push_str("''"),
            '\\' => escaped.push_str("\\\\"),
            '\0' => escaped.push_str("\\0"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\x1a' => escaped.push_str("\\Z"),
            _ => escaped.push(ch),
          }
        }
        escaped
      }
      // A NUL byte has no representation in a PostgreSQL or SQLite text
      // literal; it is left in place so the statement is rejected loudly
      // instead of silently storing a different value.
      SqlDialect::PostgreSQL | SqlDialect::SQLite => value.replace('\'', "''"),
    }
  }
}

impl Default for SqlQueryBuilder {
  fn default() -> Self {
    Self::new(SqlDialect::PostgreSQL)
  }
}

#[cfg(test)]
mod tests;
