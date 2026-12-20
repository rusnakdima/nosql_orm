// Runtime routing configuration: named backends, a default target, per
// collection routes and mirror targets.
//
// The configuration is data an app supplies at runtime. Nothing here knows
// an app's name or its collections: a collection is routed because the
// configuration says so.

use crate::error::{OrmError, OrmResult};
use serde_json::Value;
use std::collections::BTreeMap;

// Which backend a collection goes to, which backend unrouted collections
// fall back to, and which backends receive a copy of every write.
//
// Target names are labels the app registers with `RoutingStorage`; they are
// not provider names, so two backends of the same provider can coexist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutingConfig {
  default_target: Option<String>,
  routes: BTreeMap<String, String>,
  mirrors: Vec<String>,
}

impl RoutingConfig {
  pub fn new() -> Self {
    Self::default()
  }

  // The backend unrouted collections go to.
  pub fn with_default_target(mut self, target: impl Into<String>) -> Self {
    self.default_target = Some(target.into());
    self
  }

  // Send one collection to a specific backend.
  pub fn route(mut self, collection: impl Into<String>, target: impl Into<String>) -> Self {
    self.routes.insert(collection.into(), target.into());
    self
  }

  // Copy every write onto this backend too. Repeated names collapse to one.
  pub fn mirror(mut self, target: impl Into<String>) -> Self {
    let target = target.into();
    if !self.mirrors.contains(&target) {
      self.mirrors.push(target);
    }
    self
  }

  pub fn default_target(&self) -> Option<&str> {
    self.default_target.as_deref()
  }

  pub fn routes(&self) -> &BTreeMap<String, String> {
    &self.routes
  }

  pub fn mirrors(&self) -> &[String] {
    &self.mirrors
  }

  // The target a collection goes to: its explicit route first, then the
  // default. `None` means the collection cannot be routed.
  pub fn target_for(&self, collection: &str) -> Option<&str> {
    self
      .routes
      .get(collection)
      .map(String::as_str)
      .or(self.default_target.as_deref())
  }

  // Every backend name the configuration references, for registration
  // checks. Sorted and deduplicated.
  pub fn referenced_targets(&self) -> Vec<&str> {
    let mut names: Vec<&str> = self
      .default_target
      .iter()
      .map(String::as_str)
      .chain(self.routes.values().map(String::as_str))
      .chain(self.mirrors.iter().map(String::as_str))
      .collect();
    names.sort_unstable();
    names.dedup();
    names
  }

  // Parse the JSON an app can ship or build at runtime:
  //
  //   {
  //     "default": "primary",
  //     "routes": { "tasks": "analytics" },
  //     "mirrors": ["backup"]
  //   }
  //
  // Every field is optional. Unknown fields are ignored so a newer
  // configuration file still loads here.
  pub fn from_json(value: &Value) -> OrmResult<Self> {
    let object = value
      .as_object()
      .ok_or_else(|| OrmError::Validation("routing config must be a JSON object".to_string()))?;
    let mut config = Self::new();
    if let Some(default) = object.get("default") {
      config.default_target = Some(target_name(default, "default")?);
    }
    if let Some(routes) = object.get("routes") {
      let routes = routes.as_object().ok_or_else(|| {
        OrmError::Validation("routing config 'routes' must be an object".to_string())
      })?;
      for (collection, target) in routes {
        if collection.trim().is_empty() {
          return Err(OrmError::Validation(
            "routing config 'routes' has an empty collection name".to_string(),
          ));
        }
        config
          .routes
          .insert(collection.clone(), target_name(target, "routes")?);
      }
    }
    if let Some(mirrors) = object.get("mirrors") {
      let mirrors = mirrors.as_array().ok_or_else(|| {
        OrmError::Validation("routing config 'mirrors' must be an array".to_string())
      })?;
      for target in mirrors {
        let target = target_name(target, "mirrors")?;
        if !config.mirrors.contains(&target) {
          config.mirrors.push(target);
        }
      }
    }
    Ok(config)
  }
}

fn target_name(value: &Value, field: &str) -> OrmResult<String> {
  value
    .as_str()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .ok_or_else(|| {
      OrmError::Validation(format!(
        "routing config '{field}' entries must be non-empty strings"
      ))
    })
}
