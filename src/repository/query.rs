use crate::entity::Entity;
use crate::error::OrmResult;
use crate::provider::Storage;
use crate::query::{Cursor, Filter, OrderBy, PaginatedResult, QueryBuilder, SortDirection};
use serde_json::Value;

use super::Repository;

pub struct RepositoryQuery<'r, E, P>
where
  E: Entity,
  P: Storage,
{
  repo: &'r Repository<E, P>,
  builder: QueryBuilder,
  table_override: Option<String>,
}

impl<'r, E, P> RepositoryQuery<'r, E, P>
where
  E: Entity,
  P: Storage,
{
  pub fn where_eq(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
    self.builder = self.builder.where_eq(field, value);
    self
  }
  pub fn where_ne(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
    self.builder = self.builder.where_ne(field, value);
    self
  }
  pub fn where_gt(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
    self.builder = self.builder.where_gt(field, value);
    self
  }
  pub fn where_lt(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
    self.builder = self.builder.where_lt(field, value);
    self
  }
  pub fn where_contains(mut self, field: impl Into<String>, sub: impl Into<String>) -> Self {
    self.builder = self.builder.where_contains(field, sub);
    self
  }
  pub fn where_in(mut self, field: impl Into<String>, values: Vec<Value>) -> Self {
    self.builder = self.builder.where_in(field, values);
    self
  }
  pub fn order_by(mut self, order: OrderBy) -> Self {
    self.builder = self.builder.order_by(order);
    self
  }
  pub fn skip(mut self, n: u64) -> Self {
    self.builder = self.builder.skip(n);
    self
  }
  pub fn limit(mut self, n: u64) -> Self {
    self.builder = self.builder.limit(n);
    self
  }
  pub fn with_relation(mut self, name: impl Into<String>) -> Self {
    self.builder = self.builder.with_relation(name);
    self
  }
  pub fn filter(mut self, f: Filter) -> Self {
    self.builder = self.builder.filter(f);
    self
  }
  pub fn select(mut self, fields: &[&str]) -> Self {
    self.builder = self.builder.select(fields);
    self
  }
  pub fn exclude(mut self, fields: &[&str]) -> Self {
    self.builder = self.builder.exclude(fields);
    self
  }

  pub fn table(&self) -> String {
    self.table_override.clone().unwrap_or_else(E::table_name)
  }

  #[cfg(feature = "inheritance")]
  pub fn with_table(mut self, table: impl Into<String>) -> Self {
    self.table_override = Some(table.into());
    self
  }

  fn entity_filter(&self) -> Option<Filter> {
    self.builder.build_filter().map(|f| f.for_entity::<E>())
  }

  pub async fn find(self) -> OrmResult<Vec<E>> {
    let filter = self.entity_filter();
    let (sort_field, sort_asc) = match &self.builder.order {
      Some(o) => (Some(o.field.as_str()), o.direction == SortDirection::Asc),
      None => (None, true),
    };
    let docs = self
      .repo
      .provider
      .find_many(
        &self.table(),
        filter.as_ref(),
        self.builder.skip,
        self.builder.limit,
        sort_field,
        sort_asc,
      )
      .await?;

    docs.into_iter().map(E::from_value).collect()
  }

  pub async fn find_with_cursor(self, cursor: Option<Cursor>) -> OrmResult<PaginatedResult<E>> {
    let table = self.table();
    let mut builder = self.builder;

    if let Some(c) = cursor {
      let cursor_filter = c.as_filter();
      builder = builder.filter(cursor_filter);
    }

    let filter = builder.build_filter().map(|f| f.for_entity::<E>());
    let (sort_field, sort_asc) = match &builder.order {
      Some(o) => (Some(o.field.as_str()), o.direction == SortDirection::Asc),
      None => (Some("id"), true),
    };

    // One extra row is the look-ahead: its presence is the only reliable
    // "there is another page" signal.
    let fetch_limit = builder.limit.map(|limit| limit.saturating_add(1));
    let mut docs = self
      .repo
      .provider
      .find_many(
        &table,
        filter.as_ref(),
        None,
        fetch_limit,
        sort_field,
        sort_asc,
      )
      .await?;

    let has_more = match builder.limit {
      Some(limit) => docs.len() as u64 > limit,
      None => false,
    };
    if let (true, Some(limit)) = (has_more, builder.limit) {
      docs.truncate(limit as usize);
    }

    let next_cursor = if has_more {
      docs.last().and_then(|doc| {
        let id = doc.get("id").and_then(|v| v.as_str())?.to_string();
        let sort_field = sort_field.unwrap_or("id");
        let last_value = doc
          .get(sort_field)
          .cloned()
          .unwrap_or(Value::String(id.clone()));
        Some(Cursor::new(id.clone(), sort_field.to_string(), sort_asc).with_last_value(last_value))
      })
    } else {
      None
    };

    let entities: Vec<E> = docs
      .into_iter()
      .map(E::from_value)
      .collect::<Result<Vec<_>, _>>()?;

    Ok(PaginatedResult {
      data: entities,
      next_cursor,
      has_more,
    })
  }

  pub async fn find_one(self) -> OrmResult<Option<E>> {
    Ok(self.limit(1).find().await?.into_iter().next())
  }

  pub async fn find_raw(self) -> OrmResult<Vec<Value>> {
    let filter = self.entity_filter();
    let projection = self.builder.get_projection().cloned();
    let (sort_field, sort_asc) = match &self.builder.order {
      Some(o) => (Some(o.field.as_str()), o.direction == SortDirection::Asc),
      None => (None, true),
    };
    let docs = self
      .repo
      .provider
      .find_many(
        &self.table(),
        filter.as_ref(),
        self.builder.skip,
        self.builder.limit,
        sort_field,
        sort_asc,
      )
      .await?;
    // The raw path returns documents, so the projection is applied here; the
    // typed `find` keeps every field the entity needs to deserialize.
    match projection {
      Some(projection) => Ok(
        docs
          .into_iter()
          .map(|doc| projection.apply_recursive(&doc))
          .collect(),
      ),
      None => Ok(docs),
    }
  }

  pub async fn count(self) -> OrmResult<u64> {
    let filter = self.entity_filter();
    self
      .repo
      .provider
      .count(&self.table(), filter.as_ref())
      .await
  }
}

impl<E, P> Repository<E, P>
where
  E: Entity,
  P: Storage,
{
  pub fn query(&self) -> RepositoryQuery<'_, E, P> {
    let builder = if E::is_soft_deletable() {
      QueryBuilder::new().where_is_null("deleted_at")
    } else {
      QueryBuilder::new()
    };
    RepositoryQuery {
      repo: self,
      builder,
      table_override: None,
    }
  }

  #[cfg(feature = "lazy")]
  pub(crate) fn fork(&self) -> Repository<E, P> {
    Repository {
      provider: self.provider.clone(),
      events: self.events.clone(),
      query_timeout: self.query_timeout.clone(),
      id_generator: self.id_generator.clone(),
      _phantom: std::marker::PhantomData,
    }
  }

  pub fn query_including_deleted(&self) -> RepositoryQuery<'_, E, P> {
    RepositoryQuery {
      repo: self,
      builder: QueryBuilder::new(),
      table_override: None,
    }
  }
}
