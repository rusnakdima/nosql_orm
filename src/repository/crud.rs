use crate::entity::Entity;
use crate::error::{OrmError, OrmResult};
use crate::provider::Storage;
use crate::query::Filter;
use crate::timestamps::apply_timestamps;
use crate::validators::Validate;
use serde_json::Value;

use super::Repository;

impl<E, P> Repository<E, P>
where
  E: Entity,
  P: Storage,
{
  pub async fn insert(&self, mut entity: E) -> OrmResult<E>
  where
    E: Validate,
  {
    entity.validate()?;
    if entity.get_id().is_none() {
      entity.set_id(self.id_generator.generate().await?);
    }
    let mut doc = entity.to_value()?;
    apply_timestamps(&mut doc, true);
    let stored = self.provider.insert(&Self::collection(), doc).await?;
    let result = E::from_value(stored)?;
    if let Some(ref events) = self.events {
      events
        .dispatch_insert(&crate::entity::expand_value::<E>(result.to_value()?))
        .await?;
    }
    Ok(result)
  }

  pub async fn update(&self, entity: E) -> OrmResult<E>
  where
    E: Validate,
  {
    entity.validate()?;
    let id = entity
      .get_id()
      .ok_or_else(|| OrmError::InvalidQuery("Cannot update entity without an id".to_string()))?;
    let before_doc = self.provider.find_by_id(&Self::collection(), &id).await?;
    let mut doc = entity.to_value()?;
    apply_timestamps(&mut doc, false);
    let stored = self.provider.update(&Self::collection(), &id, doc).await?;
    let result = E::from_value(stored)?;
    if let Some(ref events) = self.events {
      let before_value = crate::entity::expand_value::<E>(
        before_doc.clone().unwrap_or_else(|| serde_json::json!({})),
      );
      events
        .dispatch_update(
          &before_value,
          &crate::entity::expand_value::<E>(result.to_value()?),
        )
        .await?;
    }
    Ok(result)
  }

  pub async fn update_with_immutable(&self, entity: E, immutable_fields: &[&str]) -> OrmResult<E>
  where
    E: Validate,
  {
    entity.validate()?;
    let id = entity
      .get_id()
      .ok_or_else(|| OrmError::InvalidQuery("Cannot update entity without an id".to_string()))?;
    let before_doc = self.provider.find_by_id(&Self::collection(), &id).await?;
    let before_doc_clone = before_doc.clone();
    let mut doc = entity.to_value()?;
    apply_timestamps(&mut doc, false);

    if let (Some(existing), Some(new_doc)) = (before_doc, doc.as_object_mut()) {
      for field in immutable_fields {
        if let Some(value) = existing.get(*field) {
          new_doc.insert(field.to_string(), value.clone());
        }
      }
    }

    let stored = self.provider.update(&Self::collection(), &id, doc).await?;
    let result = E::from_value(stored)?;
    if let Some(ref events) = self.events {
      let before_value =
        crate::entity::expand_value::<E>(before_doc_clone.unwrap_or_else(|| serde_json::json!({})));
      events
        .dispatch_update(
          &before_value,
          &crate::entity::expand_value::<E>(result.to_value()?),
        )
        .await?;
    }
    Ok(result)
  }

  pub async fn save(&self, entity: E) -> OrmResult<E>
  where
    E: Validate,
  {
    if entity.get_id().is_some() {
      self.update(entity).await
    } else {
      self.insert(entity).await
    }
  }

  pub async fn insert_many(&self, entities: Vec<E>) -> OrmResult<usize> {
    if entities.is_empty() {
      return Ok(0);
    }
    let mut count = 0;
    for mut entity in entities {
      if entity.get_id().is_none() {
        entity.set_id(self.id_generator.generate().await?);
      }
      let mut doc = entity.to_value()?;
      apply_timestamps(&mut doc, true);
      self.provider.insert(&Self::collection(), doc).await?;
      count += 1;
    }
    Ok(count)
  }

  pub async fn update_many(&self, filter: Option<Filter>, updates: Value) -> OrmResult<usize> {
    let filter = filter.map(|f| f.for_entity::<E>());
    let updates = crate::entity::flatten_value::<E>(updates);
    self
      .provider
      .update_many(&Self::collection(), filter, updates)
      .await
  }

  pub async fn upsert_many(&self, entities: Vec<E>) -> OrmResult<usize>
  where
    E: Validate,
  {
    if entities.is_empty() {
      return Ok(0);
    }
    let mut count = 0;
    for entity in entities {
      self.save(entity).await?;
      count += 1;
    }
    Ok(count)
  }

  // Deletes every document matching `filter`. `None` matches every row on
  // every provider; `delete_all()` is the explicit spelling of that.
  pub async fn delete_many(&self, filter: Option<Filter>) -> OrmResult<usize> {
    let filter = filter.map(|f| f.for_entity::<E>());
    self.provider.delete_many(&Self::collection(), filter).await
  }

  // Deletes every document of this entity's collection.
  pub async fn delete_all(&self) -> OrmResult<usize> {
    self.provider.delete_many(&Self::collection(), None).await
  }

  pub async fn patch(&self, id: impl AsRef<str>, patch: Value) -> OrmResult<E> {
    let id = id.as_ref();
    let before_doc = self.provider.find_by_id(&Self::collection(), id).await?;
    let patch = crate::entity::flatten_value::<E>(patch);
    let stored = self.provider.patch(&Self::collection(), id, patch).await?;
    let result = E::from_value(stored)?;
    if let Some(ref events) = self.events {
      let before_value =
        crate::entity::expand_value::<E>(before_doc.unwrap_or_else(|| serde_json::json!({})));
      events
        .dispatch_update(
          &before_value,
          &crate::entity::expand_value::<E>(result.to_value()?),
        )
        .await?;
    }
    Ok(result)
  }

  pub async fn save_from_value(&self, value: Value) -> OrmResult<E> {
    let id = value.get("id").and_then(|v| v.as_str()).map(String::from);
    if let Some(id) = id {
      if self
        .provider
        .find_by_id(&Self::collection(), &id)
        .await?
        .is_some()
      {
        return self.update_from_value(value).await;
      }
    }
    let mut entity = E::from_value(value)?;
    if entity.get_id().is_none() {
      entity.set_id(self.id_generator.generate().await?);
    }
    let mut doc = entity.to_value()?;
    apply_timestamps(&mut doc, true);
    let stored = self.provider.insert(&Self::collection(), doc).await?;
    E::from_value(stored)
  }

  pub async fn update_from_value(&self, value: Value) -> OrmResult<E> {
    let id = value
      .get("id")
      .ok_or_else(|| OrmError::InvalidQuery("Cannot update without id".to_string()))?
      .as_str()
      .ok_or_else(|| OrmError::InvalidQuery("Id must be string".to_string()))?;
    let mut doc = crate::entity::flatten_value::<E>(value.clone());
    apply_timestamps(&mut doc, false);
    let stored = self.provider.update(&Self::collection(), id, doc).await?;
    E::from_value(stored)
  }
}
