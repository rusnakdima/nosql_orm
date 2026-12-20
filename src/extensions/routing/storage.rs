// `Storage` wrapper that routes each collection to one backend and mirrors
// writes onto the others.
//
// Reads go to the routed backend only - never to a mirror, and never with an
// implicit fallback: a document that exists only on a mirror is invisible
// through the router, so replicas cannot silently diverge from what the app
// reads. Writes go to the routed backend first and are then copied to every
// configured mirror.
//
// Mirrors are not transactional with the primary: there is no distributed
// commit across backends. A failed mirror write leaves the primary write in
// place; `MirrorPolicy` decides whether that failure is reported to the
// caller or only logged.

use super::config::RoutingConfig;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{Capability, IndexInfo, ProviderCapabilities, Storage};
use crate::query::Filter;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;

// What a failed mirror write does to the caller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MirrorPolicy {
  // Log the failure and return the primary result. The app stays available;
  // the mirror is behind until the next successful write or a repair sync.
  #[default]
  BestEffort,
  // Return an error. The primary write already happened, so the caller must
  // treat the operation as "applied, replication failed", not "not applied".
  Strict,
}

#[derive(Clone)]
pub struct RoutingStorage<B: Storage> {
  backends: BTreeMap<String, B>,
  config: RoutingConfig,
  mirror_policy: MirrorPolicy,
}

impl<B: Storage> RoutingStorage<B> {
  // Register the named backends and the routing configuration. Every target
  // the configuration references must be registered; an unknown name is
  // rejected here rather than at the first write.
  pub fn new(
    backends: impl IntoIterator<Item = (String, B)>,
    config: RoutingConfig,
  ) -> OrmResult<Self> {
    Self::with_policy(backends, config, MirrorPolicy::default())
  }

  pub fn with_policy(
    backends: impl IntoIterator<Item = (String, B)>,
    config: RoutingConfig,
    mirror_policy: MirrorPolicy,
  ) -> OrmResult<Self> {
    let mut registered = BTreeMap::new();
    for (name, backend) in backends {
      let name = name.trim().to_string();
      if name.is_empty() {
        return Err(OrmError::Validation(
          "routing backend name is empty".to_string(),
        ));
      }
      if registered.insert(name.clone(), backend).is_some() {
        return Err(OrmError::Validation(format!(
          "duplicate routing backend '{name}'"
        )));
      }
    }
    if registered.is_empty() {
      return Err(OrmError::Validation(
        "routing needs at least one backend".to_string(),
      ));
    }
    for target in config.referenced_targets() {
      if !registered.contains_key(target) {
        return Err(OrmError::Validation(format!(
          "routing config names unknown backend '{target}'"
        )));
      }
    }
    Ok(Self {
      backends: registered,
      config,
      mirror_policy,
    })
  }

  pub fn config(&self) -> &RoutingConfig {
    &self.config
  }

  pub fn mirror_policy(&self) -> MirrorPolicy {
    self.mirror_policy
  }

  // The backend registered under `name`, for direct administration.
  pub fn backend(&self, name: &str) -> Option<&B> {
    self.backends.get(name)
  }

  // The name of the backend `collection` is routed to, after the default.
  pub fn routed_target(&self, collection: &str) -> Option<&str> {
    self.config.target_for(collection)
  }

  fn target_for(&self, collection: &str) -> OrmResult<(&str, &B)> {
    let name = self.config.target_for(collection).ok_or_else(|| {
      OrmError::Validation(format!(
        "no backend routed for collection '{collection}' and no default target configured"
      ))
    })?;
    let backend = self
      .backends
      .get(name)
      .ok_or_else(|| OrmError::Validation(format!("routing backend '{name}' is not registered")))?;
    Ok((name, backend))
  }

  // The mirrors of a write, minus the primary itself (mirroring a backend
  // onto itself would apply the write twice).
  fn mirror_targets(&self, primary: &str) -> Vec<(&str, &B)> {
    self
      .config
      .mirrors()
      .iter()
      .filter(|name| name.as_str() != primary)
      .filter_map(|name| {
        self
          .backends
          .get_key_value(name)
          .map(|(key, backend)| (key.as_str(), backend))
      })
      .collect()
  }

  fn mirror_failure(&self, target: &str, collection: &str, error: OrmError) -> OrmResult<()> {
    match self.mirror_policy {
      MirrorPolicy::BestEffort => {
        tracing::warn!(
          mirror = target,
          collection,
          error = %error,
          "routing: mirror write failed; the primary write is kept"
        );
        Ok(())
      }
      MirrorPolicy::Strict => Err(OrmError::Provider(format!(
        "mirror '{target}' failed for collection '{collection}': {error}"
      ))),
    }
  }
}

// Copy one document onto a mirror. The copy is an upsert, not a bare insert:
// a mirror that already holds the id (a retry, or drift healed by the next
// write) is updated instead of failing with a duplicate.
async fn mirror_document<B: Storage>(backend: &B, collection: &str, doc: &Value) -> OrmResult<()> {
  let id = doc.get("id").and_then(Value::as_str);
  match id {
    Some(id) if backend.exists(collection, id).await? => {
      backend.update(collection, id, doc.clone()).await?;
    }
    _ => {
      backend.insert(collection, doc.clone()).await?;
    }
  }
  Ok(())
}

#[async_trait]
impl<B: Storage> Storage for RoutingStorage<B> {
  async fn insert(&self, collection: &str, doc: Value) -> OrmResult<Value> {
    let (target, primary) = self.target_for(collection)?;
    let stored = primary.insert(collection, doc).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror_document(mirror, collection, &stored).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(stored)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self
      .target_for(collection)?
      .1
      .find_by_id(collection, id)
      .await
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
    self
      .target_for(collection)?
      .1
      .find_many(collection, filter, skip, limit, sort_by, sort_asc)
      .await
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    let (target, primary) = self.target_for(collection)?;
    let stored = primary.update(collection, id, doc).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror_document(mirror, collection, &stored).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(stored)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    let (target, primary) = self.target_for(collection)?;
    let stored = primary.patch(collection, id, patch).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror_document(mirror, collection, &stored).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(stored)
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    let (target, primary) = self.target_for(collection)?;
    let deleted = primary.delete(collection, id).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror.delete(collection, id).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(deleted)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    let (target, primary) = self.target_for(collection)?;
    let removed = primary.delete_many(collection, filter.clone()).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror.delete_many(collection, filter.clone()).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(removed)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    let (target, primary) = self.target_for(collection)?;
    let updated = primary
      .update_many(collection, filter.clone(), updates.clone())
      .await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror
        .update_many(collection, filter.clone(), updates.clone())
        .await
      {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(updated)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self
      .target_for(collection)?
      .1
      .count(collection, filter)
      .await
  }

  async fn aggregate(&self, collection: &str, pipeline: Vec<Value>) -> OrmResult<Vec<Value>> {
    self
      .target_for(collection)?
      .1
      .aggregate(collection, pipeline)
      .await
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    let (target, primary) = self.target_for(collection)?;
    primary.create_index(collection, index).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror.create_index(collection, index).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(())
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    let (target, primary) = self.target_for(collection)?;
    primary.drop_index(collection, index_name).await?;
    for (name, mirror) in self.mirror_targets(target) {
      if let Err(error) = mirror.drop_index(collection, index_name).await {
        self.mirror_failure(name, collection, error)?;
      }
    }
    Ok(())
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self
      .target_for(collection)?
      .1
      .list_indexes(collection)
      .await
  }

  async fn health_check(&self) -> OrmResult<bool> {
    for backend in self.backends.values() {
      if !backend.health_check().await? {
        return Ok(false);
      }
    }
    Ok(true)
  }

  // A router can only promise what every backend it fronts supports; the
  // per-collection target may support more, and callers that need it can ask
  // the backend directly.
  fn capabilities(&self) -> ProviderCapabilities {
    let mut capabilities = ProviderCapabilities::none();
    for capability in Capability::ALL {
      if self
        .backends
        .values()
        .all(|backend| backend.supports(capability))
      {
        capabilities = capabilities.with(capability);
      }
    }
    capabilities
  }
}
