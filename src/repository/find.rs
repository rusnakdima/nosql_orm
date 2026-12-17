use crate::entity::{Entity, FrontendProjection};
use crate::error::{OrmError, OrmResult};
use crate::provider::Storage;
use crate::query::{Filter, Projection};
use serde_json::Value;
use tokio::time::{timeout, Duration};

use super::Repository;

impl<E, P> Repository<E, P>
where
  E: Entity,
  P: Storage,
{
  pub async fn find_by_id(&self, id: impl AsRef<str>) -> OrmResult<Option<E>> {
    match self
      .provider
      .find_by_id(&Self::collection(), id.as_ref())
      .await?
    {
      Some(v) => Ok(Some(E::from_value(v)?)),
      None => Ok(None),
    }
  }

  pub async fn get_by_id(&self, id: impl AsRef<str>) -> OrmResult<E> {
    self
      .find_by_id(id.as_ref())
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", Self::collection(), id.as_ref())))
  }

  // The default reads exclude soft-deleted rows for a soft-deletable entity,
  // the same contract as `query()`. `find_all_including_deleted` is the
  // explicit door to them (and `find_by_id` stays unfiltered by id).
  fn active_filter() -> Option<Filter> {
    if E::is_soft_deletable() {
      Some(Filter::IsNull("deleted_at".to_string()))
    } else {
      None
    }
  }

  pub async fn find_all(&self) -> OrmResult<Vec<E>> {
    let filter = Self::active_filter();
    let docs = self
      .provider
      .find_many(&Self::collection(), filter.as_ref(), None, None, None, true)
      .await?;
    docs.into_iter().map(E::from_value).collect()
  }

  pub async fn find_all_including_deleted(&self) -> OrmResult<Vec<E>> {
    let docs = self.provider.find_all(&Self::collection()).await?;
    docs.into_iter().map(E::from_value).collect()
  }

  pub async fn count(&self) -> OrmResult<u64> {
    let filter = Self::active_filter();
    self
      .provider
      .count(&Self::collection(), filter.as_ref())
      .await
  }

  pub async fn exists(&self, id: impl AsRef<str>) -> OrmResult<bool> {
    if !E::is_soft_deletable() {
      return self.provider.exists(&Self::collection(), id.as_ref()).await;
    }
    // A soft-deleted row does not exist for the default reads.
    let doc = self
      .provider
      .find_by_id(&Self::collection(), id.as_ref())
      .await?;
    Ok(doc.is_some_and(|d| d.get("deleted_at").is_none_or(Value::is_null)))
  }

  pub async fn find_for_frontend(&self) -> OrmResult<Vec<E>>
  where
    E: FrontendProjection,
  {
    let projection = Projection::exclude(E::frontend_excluded_fields().as_slice());
    let filter = Self::active_filter();
    let docs = self
      .provider
      .find_many(&Self::collection(), filter.as_ref(), None, None, None, true)
      .await?;
    let filtered: Vec<Value> = docs
      .into_iter()
      .map(|doc| projection.apply_recursive(&crate::entity::expand_value::<E>(doc)))
      .collect();
    filtered.into_iter().map(E::from_value).collect()
  }

  pub async fn find_by_id_for_frontend(&self, id: impl AsRef<str>) -> OrmResult<Option<E>>
  where
    E: FrontendProjection,
  {
    let projection = Projection::exclude(E::frontend_excluded_fields().as_slice());
    match self
      .provider
      .find_by_id(&Self::collection(), id.as_ref())
      .await?
    {
      Some(v) => {
        let filtered = projection.apply_recursive(&crate::entity::expand_value::<E>(v));
        Ok(Some(E::from_value(filtered)?))
      }
      None => Ok(None),
    }
  }

  pub async fn find_by_id_with_timeout(&self, id: impl AsRef<str>) -> OrmResult<Option<E>> {
    let timeout_ms = self
      .query_timeout
      .as_ref()
      .map(|t| t.timeout_ms)
      .unwrap_or(30000);
    let result = timeout(
      Duration::from_millis(timeout_ms),
      self.provider.find_by_id(&Self::collection(), id.as_ref()),
    )
    .await;
    match result {
      Ok(Ok(Some(v))) => Ok(Some(E::from_value(v)?)),
      Ok(Ok(None)) => Ok(None),
      Ok(Err(e)) => Err(e),
      Err(_) => Err(OrmError::Timeout(format!(
        "Query timed out after {}ms",
        timeout_ms
      ))),
    }
  }

  pub async fn find_all_with_timeout(&self) -> OrmResult<Vec<E>> {
    let timeout_ms = self
      .query_timeout
      .as_ref()
      .map(|t| t.timeout_ms)
      .unwrap_or(30000);
    match timeout(Duration::from_millis(timeout_ms), self.find_all()).await {
      Ok(result) => result,
      Err(_) => Err(OrmError::Timeout(format!(
        "Query timed out after {}ms",
        timeout_ms
      ))),
    }
  }

  pub async fn count_with_timeout(&self) -> OrmResult<u64> {
    let timeout_ms = self
      .query_timeout
      .as_ref()
      .map(|t| t.timeout_ms)
      .unwrap_or(30000);
    match timeout(Duration::from_millis(timeout_ms), self.count()).await {
      Ok(result) => result,
      Err(_) => Err(OrmError::Timeout(format!(
        "Query timed out after {}ms",
        timeout_ms
      ))),
    }
  }
}
