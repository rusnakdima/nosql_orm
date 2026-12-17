use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::admin_types::CollectionOptions;
use crate::error::{OrmError, OrmResult};
use crate::nosql_index::NosqlIndex;
use crate::provider::{
  AdminCommands, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, FieldInfo,
  IndexInfo, ProviderCapabilities, RawResult, SchemaIntrospection, Storage, TransactionControl,
  TransactionId,
};
use crate::providers::kv_common::validate_collection_name;
use crate::query::Filter;
use crate::utils::{compare_values, get_document_id_string};

type Store = Arc<RwLock<HashMap<String, Vec<Value>>>>;

fn collection_path(base_dir: &Path, collection: &str) -> OrmResult<PathBuf> {
  validate_collection_name(collection)?;
  Ok(base_dir.join(collection))
}

fn doc_path(base_dir: &Path, collection: &str, id: &str) -> OrmResult<PathBuf> {
  validate_collection_name(collection)?;
  // id may contain '.' which maps to '/' on disk.
  let rel = id.replace('.', "/");
  if rel.contains("..") || rel.starts_with('/') || rel.starts_with('.') {
    return Err(OrmError::InvalidInput(format!(
      "invalid document id: {}",
      id
    )));
  }
  Ok(base_dir.join(collection).join(format!("{}.json", rel)))
}

fn id_of(doc: &Value) -> Option<String> {
  doc
    .get("id")
    .and_then(|v| v.as_str())
    .map(|s| s.to_string())
}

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

  fn read_entries(
    &self,
    entries: std::fs::ReadDir,
    docs: &mut Vec<Value>,
    visited: &mut std::collections::HashSet<PathBuf>,
  ) -> OrmResult<()> {
    for entry in entries {
      let result: OrmResult<()> = (|| {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
          // A symlink can point back up the tree: read each real directory
          // once so a cycle terminates instead of overflowing the stack.
          let canonical = std::fs::canonicalize(&path)?;
          if !visited.insert(canonical) {
            return Ok(());
          }
          self.read_entries(std::fs::read_dir(path)?, docs, visited)?;
        } else if path.extension().is_some_and(|ext| ext == "json") {
          docs.push(serde_json::from_slice(&std::fs::read(path)?)?);
        }
        Ok(())
      })();
      if self.strict_reads {
        result?;
      }
    }
    Ok(())
  }

  // Count the documents under one collection directory, with the same
  // symlink-cycle protection as `read_entries` (no JSON parsing).
  fn count_documents(
    &self,
    entries: std::fs::ReadDir,
    visited: &mut std::collections::HashSet<PathBuf>,
  ) -> OrmResult<u64> {
    let mut count = 0;
    for entry in entries {
      let entry = entry.map_err(OrmError::Io)?;
      let path = entry.path();
      let kind = entry.file_type().map_err(OrmError::Io)?;
      if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
        let canonical = std::fs::canonicalize(&path).map_err(OrmError::Io)?;
        if !visited.insert(canonical) {
          continue;
        }
        count += self.count_documents(std::fs::read_dir(path).map_err(OrmError::Io)?, visited)?;
      } else if path.extension().is_some_and(|ext| ext == "json") {
        count += 1;
      }
    }
    Ok(count)
  }

  async fn ensure_loaded(&self, collection: &str) -> OrmResult<()> {
    validate_collection_name(collection)?;
    {
      let r = self.cache.read().await;
      if r.contains_key(collection) {
        return Ok(());
      }
    }
    let dir = collection_path(&self.base_dir, collection)?;
    let mut docs: Vec<Value> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    if let Ok(canonical) = std::fs::canonicalize(&dir) {
      visited.insert(canonical);
    }
    match std::fs::read_dir(&dir) {
      Ok(entries) => self.read_entries(entries, &mut docs, &mut visited)?,
      Err(error) if self.strict_reads && error.kind() != std::io::ErrorKind::NotFound => {
        return Err(error.into())
      }
      Err(_) => {}
    }
    let mut w = self.cache.write().await;
    w.entry(collection.to_string()).or_insert(docs);
    Ok(())
  }

  fn store_document(&self, collection: &str, doc: &Value, insert: bool) -> OrmResult<()> {
    let id = get_document_id_string(doc)?;
    let path = doc_path(&self.base_dir, collection, &id)?;
    let parent = path
      .parent()
      .ok_or_else(|| OrmError::InvalidInput(id.clone()))?;
    std::fs::create_dir_all(parent)?;
    let builder = tempfile::Builder::new();
    #[cfg(unix)]
    let builder = {
      use std::os::unix::fs::PermissionsExt;
      let mut builder = builder;
      builder.permissions(std::fs::Permissions::from_mode(0o666));
      builder
    };
    let tmp = builder.tempfile_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file(), doc)?;
    if insert {
      tmp.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
          OrmError::Duplicate(format!("id={id}"))
        } else {
          OrmError::Io(error.error)
        }
      })?;
    } else {
      tmp
        .persist(path)
        .map_err(|error| OrmError::Io(error.error))?;
    }
    Ok(())
  }
}

mod admin;
mod introspection;
mod storage;
