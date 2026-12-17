use super::Repository;
use crate::entity::Entity;
use crate::error::OrmResult;
use crate::provider::Storage;
use std::collections::VecDeque;

pub trait QueryStreamTrait<E> {
  type Item;
  fn next(&mut self) -> impl std::future::Future<Output = Option<Self::Item>> + Send;
}

pub struct QueryStream<E, P>
where
  E: Entity,
  P: Storage,
{
  provider: P,
  collection: String,
  filter: Option<crate::query::Filter>,
  skip: Option<u64>,
  limit: Option<u64>,
  sort_by: Option<String>,
  sort_asc: bool,
  batch: Option<VecDeque<E>>,
  batch_size: u64,
  // Rows requested from the provider so far; the provider offset is
  // `skip + fetched`, so it accumulates across batches.
  fetched: u64,
  // Rows already handed to the caller; drives the limit.
  yielded: u64,
  // The last fetch returned fewer rows than asked for: no more rows exist.
  exhausted: bool,
  // A limit, exhaustion or an error ended the stream.
  finished: bool,
}

impl<E, P> QueryStream<E, P>
where
  E: Entity,
  P: Storage,
{
  pub fn new(
    provider: P,
    collection: impl Into<String>,
    filter: Option<crate::query::Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<String>,
    sort_asc: bool,
  ) -> Self {
    Self {
      provider,
      collection: collection.into(),
      filter,
      skip,
      limit,
      sort_by,
      sort_asc,
      batch: None,
      batch_size: 100,
      fetched: 0,
      yielded: 0,
      exhausted: false,
      finished: false,
    }
  }

  pub fn with_limit(mut self, limit: u64) -> Self {
    self.limit = Some(limit);
    self
  }

  pub fn with_skip(mut self, skip: u64) -> Self {
    self.skip = Some(skip);
    self
  }

  pub fn with_batch_size(mut self, batch_size: u64) -> Self {
    self.batch_size = batch_size;
    self
  }

  async fn fetch_batch(&mut self) -> OrmResult<()> {
    if self.batch_size == 0 {
      return Err(crate::error::OrmError::InvalidInput(
        "batch size must be greater than 0".to_string(),
      ));
    }

    // How many rows this batch may still return, never more than the limit
    // still open. Saturating: a consumed limit means "fetch nothing".
    let fetch_limit = match self.limit {
      Some(limit) => limit.saturating_sub(self.yielded).min(self.batch_size),
      None => self.batch_size,
    };
    if fetch_limit == 0 {
      self.batch = Some(VecDeque::new());
      self.exhausted = true;
      return Ok(());
    }

    let offset = self.skip.unwrap_or(0).saturating_add(self.fetched);
    let items = self
      .provider
      .find_many(
        &self.collection,
        self.filter.as_ref(),
        Some(offset),
        Some(fetch_limit),
        self.sort_by.as_deref(),
        self.sort_asc,
      )
      .await?;

    self.fetched += items.len() as u64;
    self.exhausted = (items.len() as u64) < fetch_limit;

    let entities: Vec<E> = items
      .into_iter()
      .map(|v| E::from_value(v))
      .collect::<Result<Vec<_>, _>>()?;

    self.batch = Some(entities.into());
    Ok(())
  }

  pub async fn next_item(&mut self) -> OrmResult<Option<E>> {
    if self.finished {
      return Ok(None);
    }
    loop {
      if let Some(limit) = self.limit {
        if self.yielded >= limit {
          self.finished = true;
          return Ok(None);
        }
      }

      if let Some(batch) = &mut self.batch {
        if let Some(item) = batch.pop_front() {
          self.yielded += 1;
          return Ok(Some(item));
        }
      }

      if self.exhausted {
        self.finished = true;
        return Ok(None);
      }

      if let Err(error) = self.fetch_batch().await {
        // An error ends the stream: retrying the same offset would repeat it.
        self.finished = true;
        return Err(error);
      }
    }
  }
}

impl<E, P> QueryStreamTrait<E> for QueryStream<E, P>
where
  E: Entity,
  P: Storage,
{
  type Item = OrmResult<E>;

  async fn next(&mut self) -> Option<Self::Item> {
    match self.next_item().await {
      Ok(Some(item)) => Some(Ok(item)),
      Ok(None) => None,
      // A provider error is part of the stream, not the end of it.
      Err(error) => Some(Err(error)),
    }
  }
}

impl<E, P> Repository<E, P>
where
  E: Entity,
  P: Storage,
{
  pub async fn find_stream(
    &self,
    filter: Option<crate::query::Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<String>,
    sort_asc: bool,
  ) -> OrmResult<QueryStream<E, P>> {
    Ok(QueryStream::new(
      self.provider.clone(),
      Self::collection(),
      filter,
      skip,
      limit,
      sort_by,
      sort_asc,
    ))
  }

  pub async fn find_many_stream(
    &self,
    filter: Option<crate::query::Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
  ) -> OrmResult<QueryStream<E, P>> {
    self.find_stream(filter, skip, limit, None, true).await
  }
}
