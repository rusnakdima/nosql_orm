// The one SQL document-store implementation.
//
// `Storage` for the three SQL backends used to be three near-copies of the
// same bodies: identical document preparation, identical SELECT/UPDATE/DELETE
// building, identical filter/sort/limit assembly — differing only in how a
// connection is acquired and how rows come back. That duplication was the
// Phase 4 collapse (roadmap register A3): the CRUD core now lives here, once,
// behind [`SqlExecutor`], and each backend supplies only its execution
// adapter (`execute`, `query`, index listing, capabilities).

use crate::admin_types::IndexInfo;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, ProviderCapabilities, Storage};
use crate::providers::sql::common::SqlProviderHelpers;
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::Value;

// What a SQL backend must provide for the shared `Storage` implementation.
//
// SQL text is built by [`SqlProviderHelpers`] (dialect-aware); the adapter
// only runs it and maps rows to JSON.
#[async_trait]
pub trait SqlExecutor: SqlProviderHelpers + Send + Sync + Clone + 'static {
  // Only opt in when NULL generates an id and INSERT supports RETURNING.
  async fn generates_row_id(&self, _collection: &str) -> OrmResult<bool> {
    Ok(false)
  }

  // Run a statement that returns no rows; the value is the affected-row count.
  async fn execute(&self, sql: &str, params: Vec<Value>) -> OrmResult<u64>;

  // Run a statement that returns rows; every row becomes a JSON object.
  async fn query(&self, sql: &str, params: Vec<Value>) -> OrmResult<Vec<Value>>;

  // The backend's own index introspection (PRAGMA / SHOW / pg_indexes).
  async fn list_indexes_for(&self, collection: &str) -> OrmResult<Vec<IndexInfo>>;

  // The backend's capability set. This default is what every
  // connection-owning SQL backend (SQLite, Postgres, MySQL, DuckDB, SQL
  // Server, Oracle) claims — indexes, transactions and raw queries through
  // the shared body above. A backend that cannot honour one of them
  // (ClickHouse has no interactive transactions) overrides this.
  fn sql_capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
      .with(Capability::Indexes)
      .with(Capability::Transactions)
      .with(Capability::RawQueries)
  }
}

fn snapshot_condition<E: SqlExecutor>(
  provider: &E,
  collection: &str,
  id: &str,
  expected: &Value,
  args: &mut Vec<Value>,
) -> OrmResult<String> {
  if provider.dialect() != crate::sql::types::SqlDialect::SQLite {
    return Err(OrmError::NotSupported("Conditional row writes".into()));
  }
  let conflict =
    || OrmError::InvalidInput("Row changed or unavailable. Reload before trying again.".into());
  let original = expected.as_object().ok_or_else(conflict)?;
  let key = original.get("id").ok_or_else(conflict)?;
  if !matches!(key, Value::String(_) | Value::Number(_))
    || key
      .as_str()
      .map_or_else(|| key.to_string() != id, |s| s != id)
  {
    return Err(conflict());
  }
  // Repeat the identity and full snapshot checks inside the write. A second
  // connection can commit after the editor's initial read.
  let table = provider.quote_identifier(collection);
  let mut checks = vec![
    format!("(SELECT count(*) FROM {table} WHERE id = ?) = 1"),
    "(SELECT count(*) FROM pragma_table_xinfo(?) WHERE hidden != 1) = ?".into(),
  ];
  args.extend([
    key.clone(),
    Value::String(collection.into()),
    Value::from(original.len()),
  ]);
  for (field, value) in original {
    let col = provider.quote_identifier(field);
    checks.push(format!(
      "typeof({col}) = typeof(?) AND {col} COLLATE BINARY IS ?"
    ));
    args.extend([value.clone(), value.clone()]);
  }
  Ok(checks.join(" AND "))
}

#[async_trait]
impl<E: SqlExecutor> Storage for E {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    if !doc.is_object() {
      return Err(OrmError::Validation("expected a SQL row object".into()));
    }
    let id = match doc.get("id") {
      Some(Value::String(id)) => Some(id.clone()),
      Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(n.to_string()),
      None | Some(Value::Null) if self.generates_row_id(collection).await? => {
        doc["id"] = Value::Null;
        None
      }
      None | Some(Value::Null) => {
        let id = uuid::Uuid::new_v4().to_string();
        doc["id"] = Value::String(id.clone());
        Some(id)
      }
      _ => return Err(OrmError::Validation("invalid SQL row id".into())),
    };

    let columns: Vec<String> = doc
      .as_object()
      .map(|map| map.keys().cloned().collect())
      .unwrap_or_default();
    // Values are placeholders; the values themselves are bound parameters,
    // so no document text ever becomes SQL.
    let placeholders: Vec<String> = (0..columns.len()).map(|i| self.placeholder(i)).collect();
    let params: Vec<Value> = columns
      .iter()
      .map(|column| doc.get(column).cloned().unwrap_or(Value::Null))
      .collect();
    let refs: Vec<&str> = columns.iter().map(String::as_str).collect();

    let sql = self.build_insert_plain_sql(collection, &refs, &placeholders);
    let id = if let Some(id) = id {
      self.execute(&sql, params).await?;
      id
    } else {
      // Read the allocated key from the same statement. A separate
      // last_insert_rowid() call could observe a concurrent writer.
      self
        .query(&format!("{sql} RETURNING id AS generated_id"), params)
        .await?
        .first()
        .and_then(|row| row["generated_id"].as_i64())
        .ok_or_else(|| OrmError::NotFound("Missing generated row id".into()))?
        .to_string()
    };

    self
      .find_by_id(collection, &id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("Inserted document not found: {}", id)))
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    let sql = self.build_select_by_id_sql(collection);
    let params = vec![Value::String(id.to_string())];
    let mut rows = self.query(&sql, params).await?;
    Ok(rows.pop())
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
    let mut sql = self.build_select_all_sql(collection);
    let mut params: Vec<Value> = Vec::new();

    if let Some(f) = filter {
      let (clause, values) = self.query_builder().filter_to_sql_params(f)?;
      sql.push_str(" WHERE ");
      sql.push_str(&clause);
      params = values;
    }

    if let Some(sort) = sort_by {
      let dir = if sort_asc { "ASC" } else { "DESC" };
      sql.push_str(&format!(
        " ORDER BY {} {}",
        self.quote_identifier(sort),
        dir
      ));
    }

    // SQL reads "LIMIT n OFFSET m" — the other order is a syntax error on
    // SQLite and MySQL.
    if let Some(l) = limit {
      sql.push_str(&format!(" LIMIT {}", l));
    }

    if let Some(s) = skip {
      sql.push_str(&format!(" OFFSET {}", s));
    }

    self.query(&sql, params).await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    let (set_clauses, mut params) = self.query_builder().build_set_clause(&doc, &["id"])?;
    let sql = self.build_update_by_id_plain_sql(collection, &set_clauses, params.len());
    params.push(Value::String(id.to_string()));
    self.execute(&sql, params).await?;

    self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("Document not found: {}", id)))
  }

  async fn update_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
    doc: Value,
  ) -> OrmResult<Value> {
    if doc
      .get("id")
      .is_some_and(|new| Some(new) != expected.get("id"))
    {
      return Err(OrmError::InvalidInput(
        "The row ID cannot be changed.".into(),
      ));
    }
    let (set, mut args) = self.query_builder().build_set_clause(&doc, &["id"])?;
    let predicate = snapshot_condition(self, collection, id, expected, &mut args)?;
    let table = self.quote_identifier(collection);
    let sql = format!(
      "UPDATE {table} SET {} WHERE {predicate} RETURNING *",
      set.join(", ")
    );
    self.query(&sql, args).await?.pop().ok_or_else(|| {
      OrmError::InvalidInput("Row changed or unavailable. Reload before saving again.".into())
    })
  }

  async fn delete_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
  ) -> OrmResult<bool> {
    let mut args = Vec::new();
    let predicate = snapshot_condition(self, collection, id, expected, &mut args)?;
    let table = self.quote_identifier(collection);
    let sql = format!("DELETE FROM {table} WHERE {predicate} RETURNING id");
    Ok(self.query(&sql, args).await?.len() == 1)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    // One patch rule everywhere: read the row, apply `$inc` + shallow merge,
    // write it back.
    let existing = self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("Document not found: {}", id)))?;
    let merged = crate::utils::apply_patch(existing, patch);
    self.update(collection, id, merged).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    let sql = self.build_delete_by_id_sql(collection);
    let params = vec![Value::String(id.to_string())];
    Ok(self.execute(&sql, params).await? > 0)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    let mut sql = self.build_delete_sql(collection);
    let mut params: Vec<Value> = Vec::new();

    if let Some(f) = filter {
      let (clause, values) = self.query_builder().filter_to_sql_params(&f)?;
      sql.push_str(" WHERE ");
      sql.push_str(&clause);
      params = values;
    }

    Ok(self.execute(&sql, params).await? as usize)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    let (set_clauses, set_params) = self.query_builder().build_set_clause(&updates, &[])?;
    let mut sql = self.build_update_sql(collection, &set_clauses);

    let params = if let Some(f) = filter {
      // The WHERE placeholders continue after the SET parameters.
      let (clause, values) = self
        .query_builder()
        .filter_to_sql_params_after(&f, set_params)?;
      sql.push_str(" WHERE ");
      sql.push_str(&clause);
      values
    } else {
      set_params
    };

    Ok(self.execute(&sql, params).await? as usize)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    let mut sql = self.build_count_sql(collection);
    let mut params: Vec<Value> = Vec::new();

    if let Some(f) = filter {
      let (clause, values) = self.query_builder().filter_to_sql_params(f)?;
      sql.push_str(" WHERE ");
      sql.push_str(&clause);
      params = values;
    }

    let rows = self.query(&sql, params).await?;
    let first = rows
      .first()
      .and_then(|row| row.as_object())
      .and_then(|map| map.values().next());
    match first {
      Some(Value::Number(n)) => Ok(
        n.as_u64()
          .or_else(|| n.as_i64().map(|v| v as u64))
          .unwrap_or(0),
      ),
      Some(Value::String(s)) => Ok(s.parse::<u64>().unwrap_or(0)),
      _ => Ok(0),
    }
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    let mut index_def = crate::sql::types::SqlIndexDef::new(
      index.resolved_name(collection),
      collection,
      index.get_fields().iter().map(|(f, _)| f.clone()).collect(),
    );

    if index.is_unique() {
      index_def = index_def.unique();
    }

    let sql = self.query_builder().build_create_index(&index_def);
    self.execute(&sql, Vec::new()).await?;
    Ok(())
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    let sql = self.build_drop_index_sql(collection, index_name);
    self.execute(&sql, Vec::new()).await?;
    Ok(())
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.list_indexes_for(collection).await
  }

  fn capabilities(&self) -> ProviderCapabilities {
    self.sql_capabilities()
  }
}
