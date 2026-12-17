use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::error::{OrmError, OrmResult};

type Store = Arc<RwLock<HashMap<String, Vec<Value>>>>;

#[derive(Clone)]
pub struct JsonTreeProvider {
  base_dir: PathBuf,
  cache: Store,
  strict_reads: bool,
}

impl JsonTreeProvider {
  pub fn new(base_dir: impl AsRef<Path>) -> OrmResult<Self> {
    let base_dir = base_dir.as_ref().to_path_buf();
    std::fs::create_dir_all(&base_dir).map_err(OrmError::Io)?;
    Ok(Self {
      base_dir,
      strict_reads: false,
      cache: Arc::new(RwLock::new(HashMap::new())),
    })
  }

  pub fn new_strict(base_dir: impl AsRef<Path>) -> OrmResult<Self> {
    let mut provider = Self::new(base_dir)?;
    provider.strict_reads = true;
    Ok(provider)
  }
}

mod admin;
mod introspection;
mod storage;
