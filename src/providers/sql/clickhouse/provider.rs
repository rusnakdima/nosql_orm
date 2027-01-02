use super::rewrites::{
  escape_literal_question_marks, is_insert_statement, mutation_target, parse_json_document,
  split_database, split_userinfo, translate_statement, ChParam,
};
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
use crate::provider::ProviderConfig;
use crate::providers::sql::utils::{statement_kind, value_as_u64, StatementKind};
use crate::query::{Filter, OrderBy, Projection};
use crate::sql::types::SqlDialect;
use crate::sql::SqlQueryBuilder;
use serde_json::Value;

#[derive(Clone)]
pub struct ClickHouseProvider {
  pub(super) client: clickhouse::Client,
  pub(super) dialect: SqlDialect,
  pub(super) query_builder: SqlQueryBuilder,
}

impl ClickHouseProvider {
  // The URL may carry credentials (`http://user:secret@host:8123`); the
  // crate takes them as separate calls, so they are split off here.
  pub async fn connect(url: impl AsRef<str>) -> OrmResult<Self> {
    let (clean_url, user, password) = split_userinfo(url.as_ref());
    let (endpoint, database) = split_database(&clean_url);
    let mut client = clickhouse::Client::default().with_url(endpoint);
    if let Some(database) = database {
      client = client.with_database(database);
    }
    if let Some(user) = user {
      client = client.with_user(user);
    }
    if let Some(password) = password {
      client = client.with_password(password);
    }

    Ok(Self {
      client,
      // Backtick quoting and `?` placeholders are what ClickHouse accepts
      // and what this crate's binder produces.
      dialect: SqlDialect::MySQL,
      query_builder: SqlQueryBuilder::new(SqlDialect::MySQL),
    })
  }

  pub async fn from_config(config: &ProviderConfig) -> OrmResult<Self> {
    let mut provider = Self::connect(&config.connection).await?;
    if let Some(database) = config.database.as_deref() {
      provider.client = provider.client.with_database(database);
    }
    if let Some(user) = config.options.get("user") {
      provider.client = provider.client.with_user(user.clone());
    }
    if let Some(password) = config.options.get("password") {
      provider.client = provider.client.with_password(password.clone());
    }
    Ok(provider)
  }

  pub fn dialect(&self) -> SqlDialect {
    self.dialect
  }

  pub fn query_builder(&self) -> &SqlQueryBuilder {
    &self.query_builder
  }

  pub async fn build_select(
    &self,
    table: &str,
    filter: Option<&Filter>,
    projection: Option<&Projection>,
    order_by: Option<&[OrderBy]>,
    limit: Option<u32>,
    offset: Option<u64>,
  ) -> OrmResult<String> {
    crate::sql::introspection::build_select(
      self,
      &self.query_builder,
      table,
      filter,
      projection,
      order_by,
      limit,
      offset,
    )
    .await
  }

  // The read path: bind, request the `JSON` document, split it into column
  // names and row objects.
  pub(super) async fn query_rows(
    &self,
    sql: &str,
    params: Vec<Value>,
  ) -> OrmResult<(Vec<String>, Vec<Value>)> {
    let sql = escape_literal_question_marks(sql);
    let mut query = self.client.query(&sql);
    for param in params {
      query = query.bind(ChParam(&param));
    }
    let mut cursor = query
      .fetch_bytes("JSON")
      .map_err(|e| OrmError::Query(format!("ClickHouse query: {}", e)))?;
    let body = cursor
      .collect()
      .await
      .map_err(|e| OrmError::Query(format!("ClickHouse response: {}", e)))?;
    parse_json_document(&body)
  }

  // ClickHouse reports no affected-row count for the statements the shared
  // `Storage` body runs, so a DELETE or UPDATE is preceded by a count of the
  // rows it matches. A failure there degrades the count, never the write.
  async fn count_matching(&self, sql: &str, params: &[Value]) -> Option<u64> {
    let (table, condition) = mutation_target(sql)?;
    let mut count_sql = format!("SELECT count(*) FROM {}", table);
    if let Some(condition) = condition {
      count_sql.push_str(" WHERE ");
      count_sql.push_str(&condition);
    }
    let (names, rows) = self.query_rows(&count_sql, params.to_vec()).await.ok()?;
    let first = rows.first()?;
    if let Some(value) = first.get(names.first().map(String::as_str).unwrap_or_default()) {
      return value_as_u64(value);
    }
    first.as_object()?.values().next().and_then(value_as_u64)
  }

  pub(super) async fn write(&self, sql: &str, params: Vec<Value>) -> OrmResult<u64> {
    let kind = statement_kind(sql);
    let matched = if kind == StatementKind::Write {
      self.count_matching(sql, &params).await
    } else {
      None
    };

    let translated = translate_statement(sql)?;
    let sql = escape_literal_question_marks(&translated);
    let mut query = self.client.query(&sql);
    for param in &params {
      query = query.bind(ChParam(param));
    }
    if kind == StatementKind::Write {
      // Mutations run asynchronously unless asked to wait, and the summary
      // header only carries final numbers once the query has finished.
      query = query
        .with_setting("mutations_sync", "2")
        .with_setting("wait_end_of_query", "1");
    }

    let mut cursor = query
      .fetch_bytes("JSON")
      .map_err(|e| OrmError::Query(format!("ClickHouse write: {}", e)))?;
    cursor
      .collect()
      .await
      .map_err(|e| OrmError::Query(format!("ClickHouse write: {}", e)))?;

    if let Some(matched) = matched {
      return Ok(matched);
    }

    let written = cursor.summary().and_then(|s| s.written_rows()).unwrap_or(0);
    Ok(if is_insert_statement(&translated) {
      // An INSERT that reached here succeeded; with no summary the single
      // row it was built for is the honest answer.
      if written == 0 && cursor.summary().is_none() {
        1
      } else {
        written
      }
    } else {
      written
    })
  }
}
