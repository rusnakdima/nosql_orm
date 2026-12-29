// Bounded local batch. A synced undo directory is present only between
// preparation and commit. A writer replays it before opening a crashed store.
use super::{config::validate_collection_name, JsonProvider};
use crate::error::{OrmError, OrmResult};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

const UNDO: &str = ".orm-undo-v1";

fn sync(dir: &Path) -> OrmResult<()> {
  fs::File::open(dir)?.sync_all()?;
  Ok(())
}

fn finish(dir: &Path) -> OrmResult<()> {
  let done = dir.join(format!(".finished-{}", uuid::Uuid::new_v4()));
  fs::rename(dir.join(UNDO), &done)?;
  sync(dir)?;
  // The rename is durable. Cleanup cannot turn a commit into a rejection.
  if let Err(error) = fs::remove_dir_all(done) {
    tracing::warn!("Committed JSON batch cleanup failed: {error}");
  }
  Ok(())
}

fn restore(dir: &Path) -> OrmResult<()> {
  let undo = dir.join(UNDO);
  if !fs::symlink_metadata(&undo)?.is_dir() {
    return Err(OrmError::Transaction("Invalid undo directory".into()));
  }
  let manifest = undo.join("manifest");
  if !fs::symlink_metadata(&manifest)?.is_file() {
    return Err(OrmError::Transaction("Invalid undo manifest".into()));
  }
  let names: BTreeMap<String, bool> = serde_json::from_slice(&fs::read(manifest)?)?;
  for (name, existed) in &names {
    validate_collection_name(name)?;
    if *existed && !fs::symlink_metadata(undo.join(format!("{name}.json")))?.is_file() {
      return Err(OrmError::Transaction("Invalid undo entry".into()));
    }
  }
  for (name, existed) in names {
    let target = dir.join(format!("{name}.json"));
    if existed {
      let tmp = undo.join(format!(".restore-{}", uuid::Uuid::new_v4()));
      fs::hard_link(undo.join(format!("{name}.json")), &tmp)?;
      fs::rename(&tmp, target)?;
      // POSIX rename does nothing for two links to the same inode.
      if tmp.try_exists()? {
        fs::remove_file(tmp)?;
      }
    } else if target.try_exists()? {
      fs::remove_file(target)?;
    }
  }
  sync(dir)?;
  finish(dir)
}

pub(super) async fn recover(
  dir: &Path,
  root: Option<&std::sync::Arc<super::lock::RootLock>>,
) -> OrmResult<()> {
  if !dir.join(UNDO).try_exists()? {
    return Ok(());
  }
  let root =
    root.ok_or_else(|| OrmError::Transaction("Batch recovery requires a writer".into()))?;
  let _permit = root
    .snapshot_gate
    .try_write()
    .map_err(|_| OrmError::Transaction("Batch in progress".into()))?;
  let records = root.records();
  let mut cache = records.write().await;
  if dir.join(UNDO).try_exists()? {
    restore(dir)?;
    cache.clear();
  }
  Ok(())
}

fn persist(dir: &Path, rows: &BTreeMap<String, Vec<Value>>) -> OrmResult<()> {
  let stage = dir.join(format!(".prepare-{}", uuid::Uuid::new_v4()));
  fs::create_dir(&stage)?;
  let prepare = || -> OrmResult<()> {
    let mut names = BTreeMap::new();
    for (name, records) in rows {
      let file = format!("{name}.json");
      let target = dir.join(&file);
      let metadata = match fs::symlink_metadata(&target) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
      };
      if let Some(meta) = &metadata {
        if !meta.is_file() || meta.permissions().readonly() {
          return Err(OrmError::Transaction("Invalid batch destination".into()));
        }
        // Also refuses a separately mounted destination before any rename.
        fs::hard_link(&target, stage.join(&file))?;
      }
      names.insert(name, metadata.is_some());
      let mut options = fs::OpenOptions::new();
      options.create_new(true).write(true);
      #[cfg(unix)]
      {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Never widen an existing collection when installing its replacement.
        options.mode(metadata.map_or(0o600, |m| m.permissions().mode() & 0o777));
      }
      let out = options.open(stage.join(format!("new-{name}")))?;
      serde_json::to_writer_pretty(&out, records)?;
      out.sync_all()?;
    }
    let manifest = fs::File::create_new(stage.join("manifest"))?;
    serde_json::to_writer(&manifest, &names)?;
    manifest.sync_all()?;
    sync(&stage)?;
    fs::rename(&stage, dir.join(UNDO))?;
    Ok(())
  };
  if let Err(error) = prepare() {
    let _ = fs::remove_dir_all(stage);
    return Err(error);
  }
  let apply = || -> OrmResult<()> {
    sync(dir)?;
    for name in rows.keys() {
      fs::rename(
        dir.join(UNDO).join(format!("new-{name}")),
        dir.join(format!("{name}.json")),
      )?;
    }
    sync(dir)
  };
  if let Err(error) = apply() {
    restore(dir)?;
    return Err(error);
  }
  finish(dir)
}

impl JsonProvider {
  /// Mutate only the named collections under one writer gate. Structured
  /// stores require cross-collection validation and fail closed here.
  pub async fn edit_batch<T: Send>(
    &self,
    names: &[&str],
    edit: impl FnOnce(&mut BTreeMap<String, Vec<Value>>) -> OrmResult<T> + Send,
  ) -> OrmResult<T> {
    if !cfg!(unix) {
      return Err(OrmError::NotSupported(
        "Durable JSON batches require Unix directory sync".into(),
      ));
    }
    let root = self
      .root_lock
      .clone()
      .ok_or_else(|| OrmError::Transaction("Exclusive store required".into()))?;
    if self.structure_manifest().await.is_some() {
      return Err(OrmError::NotSupported(
        "Batch requires unstructured JSON".into(),
      ));
    }
    let permit = root
      .snapshot_gate
      .clone()
      .try_write_owned()
      .map_err(|_| OrmError::Transaction("Store busy".into()))?;
    let dir = self.collections_dir();
    if dir.join(UNDO).try_exists()? {
      return Err(OrmError::Transaction("Reopen to recover batch".into()));
    }
    for name in names {
      validate_collection_name(name)?;
      if name.starts_with('_') {
        return Err(OrmError::InvalidInput("Reserved collection".into()));
      }
      self.ensure_loaded(name).await?;
    }
    let mut cache = self.cache.clone().write_owned().await;
    let mut rows = BTreeMap::new();
    for name in names {
      let values = cache
        .get(*name)
        .ok_or_else(|| OrmError::Transaction("Cache changed".into()))?;
      rows.insert(name.to_string(), values.clone());
    }
    let result = edit(&mut rows)?;
    if rows.keys().any(|k| !names.contains(&k.as_str())) {
      return Err(OrmError::InvalidInput("Unexpected batch target".into()));
    }
    rows.retain(|k, v| cache.get(k) != Some(v));
    // Match single-document identity guarantees before touching any file.
    for records in rows.values() {
      let mut ids = std::collections::HashSet::new();
      for row in records {
        if !ids.insert(crate::utils::get_document_id_string(row)?) {
          return Err(OrmError::Duplicate("Duplicate batch record ID".into()));
        }
      }
    }
    if !rows.is_empty() {
      tokio::task::spawn_blocking(move || -> OrmResult<()> {
        let _guards = (root, permit);
        if let Err(error) = persist(&dir, &rows) {
          cache.clear();
          return Err(error);
        }
        cache.extend(rows);
        Ok(())
      })
      .await
      .map_err(|e| OrmError::Transaction(e.to_string()))??;
    }
    Ok(result)
  }
}
