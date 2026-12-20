use crate::cascade::{CascadeManager, CascadeSpec};
use crate::entity::Entity;
use crate::error::{OrmError, OrmResult};
use crate::provider::Storage;
use crate::relations::WithRelations;
use crate::soft_delete::SoftDeletable;
use std::collections::HashSet;

use super::Repository;

impl<E, P> Repository<E, P>
where
  E: Entity,
  P: Storage,
{
  pub async fn delete(&self, id: impl AsRef<str>) -> OrmResult<bool>
  where
    E: WithRelations,
  {
    let id_str = id.as_ref();

    let relations = E::relations();
    let cascade = CascadeManager::new(self.provider.clone());

    // A `Restrict` relation blocks the delete before anything is removed.
    if relations.iter().any(|r| r.should_restrict()) {
      cascade.check_restrict::<E>(id_str, &relations).await?;
    }

    let has_cascade = relations.iter().any(|r| r.should_cascade_hard_delete());
    if has_cascade {
      let mut deleted = HashSet::new();
      return cascade
        .hard_delete_cascade::<E>(id_str, &relations, &mut deleted)
        .await;
    }

    if let Some(ref events) = self.events {
      if let Some(entity) = self.find_by_id(id_str).await? {
        events
          .dispatch_delete(&crate::entity::expand_value::<E>(entity.to_value()?))
          .await?;
      }
    }

    self.provider.delete(&Self::collection(), id_str).await
  }

  /// [`Repository::delete`] plus a caller-supplied relation cascade: before
  /// the row is removed, each spec deletes the rows of its collection whose
  /// field equals this row's id. The specs come from the payload at runtime,
  /// so a new cascade needs data, not a new chain.
  ///
  /// A missing row answers `false` and touches nothing. Related rows go
  /// first: a failure leaves the row in place and the call can be retried,
  /// where the reverse order would leave orphans. There is no
  /// cross-collection transaction, so a failure after some entries ran
  /// removes only those.
  pub async fn delete_with_cascade(
    &self,
    id: impl AsRef<str>,
    cascade: &[CascadeSpec],
  ) -> OrmResult<bool>
  where
    E: WithRelations,
  {
    let id_str = id.as_ref();
    if cascade.is_empty() {
      return self.delete(id_str).await;
    }

    // Related rows are only removed for a row that actually exists.
    if self
      .provider
      .find_by_id(&Self::collection(), id_str)
      .await?
      .is_none()
    {
      return Ok(false);
    }

    let relations = E::relations();
    let manager = CascadeManager::new(self.provider.clone());

    // `delete` checks this too, but only after the generic cascade ran; a
    // blocked delete must not remove related rows first.
    if relations.iter().any(|r| r.should_restrict()) {
      manager.check_restrict::<E>(id_str, &relations).await?;
    }

    manager.delete_related(id_str, cascade).await?;

    self.delete(id_str).await
  }

  pub async fn remove(&self, entity: &E) -> OrmResult<bool>
  where
    E: WithRelations,
  {
    let id = entity
      .get_id()
      .ok_or_else(|| OrmError::InvalidQuery("Cannot remove entity without an id".to_string()))?;
    self.delete(&id).await
  }

  pub async fn soft_delete(&self, id: impl AsRef<str>) -> OrmResult<bool>
  where
    E: WithRelations + SoftDeletable,
  {
    let id_str = id.as_ref();

    let relations = E::relations();
    let has_cascade = relations.iter().any(|r| r.should_cascade_soft_delete());
    if has_cascade {
      let cascade = CascadeManager::new(self.provider.clone());
      let mut deleted = HashSet::new();
      return cascade
        .soft_delete_cascade::<E>(id_str, &relations, &mut deleted)
        .await;
    }

    let patch = serde_json::json!({ "deleted_at": chrono::Utc::now() });
    self
      .provider
      .patch(&Self::collection(), id_str, patch)
      .await?;
    Ok(true)
  }

  pub async fn restore(&self, id: impl AsRef<str>) -> OrmResult<bool>
  where
    E: WithRelations + SoftDeletable,
  {
    let id_str = id.as_ref();
    let relations = E::relations();
    if relations.iter().any(|r| r.should_cascade_soft_delete()) {
      let cascade = CascadeManager::new(self.provider.clone());
      let mut restored = HashSet::new();
      return cascade
        .restore_cascade::<E>(id_str, &relations, &mut restored)
        .await;
    }
    let patch = serde_json::json!({ "deleted_at": serde_json::Value::Null });
    self
      .provider
      .patch(&Self::collection(), id_str, patch)
      .await?;
    Ok(true)
  }
}
