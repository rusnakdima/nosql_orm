use std::path::{Path, PathBuf};

use crate::structure::StructureManifest;

// The JSON provider's own document cache settings. Named for the provider so
// it does not collide with the query cache's QueryCacheConfig.
//
// The JSON provider keeps each collection fully in memory because that
// collection is the authoritative state it flushes to disk; these limits are
// therefore retained for API compatibility only and never evict documents.
// (Eviction on the authoritative store deleted persisted rows.)
#[derive(Clone)]
pub struct JsonCacheConfig {
  pub max_entries_per_collection: usize,
}

impl Default for JsonCacheConfig {
  fn default() -> Self {
    Self {
      max_entries_per_collection: 10000,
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
  // Whether a writable provider claims the store's exclusive process lock
  // (see `RootLockMode`).
  pub root_lock: RootLockMode,
}

// One process owns a JSON store folder: the provider caches each collection in
// memory and flushes the whole file, so a second process writing the same
// folder silently drops the first one's rows. A writable provider therefore
// holds an advisory exclusive lock for its lifetime; opens inside one process
// share it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RootLockMode {
  // The default for a store this process may write.
  #[default]
  Exclusive,
  // No lock. Correct for a provider that only reads, and for a root several
  // sibling programs open by design (the shared identity store): an exclusive
  // lock there would refuse the second app instead of protecting it.
  None,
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
      root_lock: RootLockMode::default(),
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

  pub fn with_root_lock(mut self, mode: RootLockMode) -> Self {
    self.root_lock = mode;
    self
  }
}

pub(super) use crate::providers::kv_common::validate_collection_name;
