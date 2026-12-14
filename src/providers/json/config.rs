use std::path::{Path, PathBuf};

use crate::error::{OrmError, OrmResult};
use crate::structure::StructureManifest;

// The JSON provider's own document cache. Named for the provider so it does
// not collide with the query cache's QueryCacheConfig.
#[derive(Clone)]
pub struct JsonCacheConfig {
  pub max_entries_per_collection: usize,
  pub ttl_seconds: Option<u64>,
}

impl Default for JsonCacheConfig {
  fn default() -> Self {
    Self {
      max_entries_per_collection: 10000,
      ttl_seconds: Some(3600),
    }
  }
}

#[derive(Clone)]
pub struct JsonProviderConfig {
  pub base_dir: PathBuf,
  pub cache_config: JsonCacheConfig,
  // Optional 3NF structure contract. Collections absent from it keep the
  // provider's historic behavior byte-for-byte.
  pub structure_manifest: Option<StructureManifest>,
}

impl JsonProviderConfig {
  pub fn new(base_dir: impl AsRef<Path>) -> Self {
    let base_dir = base_dir.as_ref();
    // Check for NOSQL_ORM_DATA_DIR environment variable
    // If set, prepend it to the base_dir to allow centralized path configuration
    let final_path = if let Ok(data_dir) = std::env::var("NOSQL_ORM_DATA_DIR") {
      PathBuf::from(data_dir).join(base_dir)
    } else {
      base_dir.to_path_buf()
    };
    Self {
      base_dir: final_path,
      cache_config: JsonCacheConfig::default(),
      structure_manifest: None,
    }
  }

  pub fn with_cache_config(mut self, config: JsonCacheConfig) -> Self {
    self.cache_config = config;
    self
  }

  pub fn with_structure_manifest(mut self, manifest: StructureManifest) -> Self {
    self.structure_manifest = Some(manifest);
    self
  }
}

pub(super) fn validate_collection_name(name: &str) -> OrmResult<()> {
  if name.is_empty() {
    return Err(OrmError::InvalidInput(
      "Collection name cannot be empty".to_string(),
    ));
  }
  if name.len() > 255 {
    return Err(OrmError::InvalidInput(
      "Collection name exceeds maximum length of 255".to_string(),
    ));
  }
  if name.contains("..") || name.contains('/') || name.contains('\\') {
    return Err(OrmError::InvalidInput(
      "Collection name contains invalid characters (path traversal)".to_string(),
    ));
  }
  if name.starts_with('.') {
    return Err(OrmError::InvalidInput(
      "Collection name cannot start with a dot".to_string(),
    ));
  }
  Ok(())
}
