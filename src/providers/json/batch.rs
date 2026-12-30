// Bounded local batch. A synced undo directory is present only between
// preparation and commit. A writer replays it before opening a crashed store.
use super::{config::validate_collection_name, JsonProvider};
use crate::error::{OrmError, OrmResult};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

const UNDO: &str = ".orm-undo-v1";

// A failed install can leave the undo journal behind even in a running
// process. A later write could be acknowledged and then lost on reopen.
pub(super) fn require_recovered(dir: &Path) -> OrmResult<()> {
  if dir.join(UNDO).try_exists()? {
    return Err(OrmError::Transaction("Reopen to recover batch".into()));
  }
  Ok(())
}

#[cfg(not(target_os = "android"))]
fn snapshot(source: &Path, destination: &Path) -> std::io::Result<()> {
  fs::hard_link(source, destination)
}

// Android app sandboxes can deny hard links even inside private storage.
// Keep the undo file intact across interrupted restores. Both preparation
// and recovery sync the containing directory before discarding the journal.
#[cfg(any(target_os = "android", all(test, unix)))]
fn copy_snapshot(source: &Path, destination: &Path) -> std::io::Result<()> {
  use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
  let mut input = fs::File::open(source)?;
  let meta = input.metadata()?;
  let mut output = fs::OpenOptions::new()
    .create_new(true)
    .write(true)
    .mode(meta.mode() & 0o777)
    .open(destination)?;
  if meta.dev() != output.metadata()?.dev() {
    return Err(std::io::Error::other("Batch crosses filesystems"));
  }
  std::io::copy(&mut input, &mut output)?;
  output.sync_all()
}

#[cfg(target_os = "android")]
use copy_snapshot as snapshot;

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

// Recovery runs under the exclusive writer gate. Reserve one staging
// slot so a crash or a full disk cannot accumulate a new copy per retry.
fn restore_file(
  undo: &Path,
  name: &str,
  target: &Path,
  make_snapshot: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
  let tmp = undo.join(".restore");
  let clear = || match fs::remove_file(&tmp) {
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
    result => result,
  };
  clear()?;
  let result =
    make_snapshot(&undo.join(format!("{name}.json")), &tmp).and_then(|()| fs::rename(&tmp, target));
  // POSIX rename can leave two links to the same inode.
  result.and(clear())
}

fn validate_batch_name(name: &str) -> OrmResult<()> {
  validate_collection_name(name)?;
  if name.starts_with('_') {
    return Err(OrmError::InvalidInput("Reserved collection".into()));
  }
  Ok(())
}

fn destination_metadata(target: &Path) -> OrmResult<Option<fs::Metadata>> {
  match fs::symlink_metadata(target) {
    Ok(meta) if meta.is_file() && !meta.permissions().readonly() => Ok(Some(meta)),
    Ok(_) => Err(OrmError::Transaction("Invalid batch destination".into())),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(e) => Err(e.into()),
  }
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
  // Check the whole rollback before removing a newly installed ledger or
  // replacing any live collection. Leave the journal intact for repair.
  for (name, existed) in &names {
    validate_batch_name(name)?;
    let file = format!("{name}.json");
    destination_metadata(&dir.join(&file))?;
    if *existed {
      let prior = undo.join(file);
      if !fs::symlink_metadata(&prior)?.is_file() {
        return Err(OrmError::Transaction("Invalid undo entry".into()));
      }
      let input = std::io::BufReader::new(fs::File::open(prior)?);
      serde_json::from_reader::<_, Vec<Value>>(input)
        .map_err(|_| OrmError::Transaction("Invalid undo collection".into()))?;
    }
  }
  for (name, existed) in names {
    let target = dir.join(format!("{name}.json"));
    if existed {
      restore_file(&undo, &name, &target, snapshot)?;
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
      let metadata = destination_metadata(&target)?;
      if metadata.is_some() {
        // Also refuses a separately mounted destination before any rename.
        snapshot(&target, &stage.join(&file))?;
      }
      names.insert(name, metadata.is_some());
      let options = JsonProvider::replacement_options(metadata.as_ref(), 0o600);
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
  /// Mutate only the named collections under one writer gate. Keep every
  /// requested key, even when clearing a collection or leaving it unchanged.
  /// Structured stores require cross-collection validation and fail closed here.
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
    require_recovered(&dir)?;
    for name in names {
      validate_batch_name(name)?;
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
    // Removing a key would silently commit the remaining half of a batch.
    if names.iter().any(|name| !rows.contains_key(*name)) {
      return Err(OrmError::InvalidInput("Missing batch target".into()));
    }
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

#[cfg(all(test, unix))]
#[tokio::test]
async fn interrupted_batch_checks_all_stock_files_before_removing_history() {
  use crate::provider::Storage;
  let root = tempfile::tempdir().unwrap();
  let undo = root.path().join(UNDO);
  let events = root.path().join("events.json");
  let lots = root.path().join("lots.json");
  let prior = undo.join("lots.json");
  let original = br#"[{"id":"tea","quantity":3}]"#;
  let installed = br#"[{"id":"tea","quantity":2}]"#;
  let ledger = br#"[{"id":"adjust","lot_id":"tea"}]"#;
  fs::create_dir(&undo).unwrap();
  fs::write(undo.join("manifest"), br#"{"events":false,"lots":true}"#).unwrap();
  fs::write(&events, ledger).unwrap();
  fs::write(&prior, original).unwrap();
  fs::create_dir(&lots).unwrap();
  assert!(JsonProvider::new(root.path()).await.is_err());
  assert_eq!(fs::read(&events).unwrap(), ledger);
  assert_eq!(fs::read(&prior).unwrap(), original);
  fs::remove_dir(&lots).unwrap();
  fs::write(&lots, installed).unwrap();
  for corrupt in ["[", "{}"] {
    fs::write(&prior, corrupt).unwrap();
    assert!(JsonProvider::new(root.path()).await.is_err());
    assert_eq!(fs::read(&events).unwrap(), ledger);
    assert_eq!(fs::read(&lots).unwrap(), installed);
    assert_eq!(fs::read_to_string(&prior).unwrap(), corrupt);
  }
  fs::write(&prior, original).unwrap();
  for _ in 0..2 {
    let db = JsonProvider::new(root.path()).await.unwrap();
    assert_eq!(db.find_all("lots").await.unwrap()[0]["quantity"], 3);
    assert_eq!(db.count("events", None).await.unwrap(), 0);
    assert!(!events.exists());
    assert!(!undo.exists());
  }
}

#[cfg(all(test, unix))]
#[test]
fn android_snapshot_is_private_exclusive_and_reusable_after_restore() {
  use std::os::unix::fs::PermissionsExt;
  let root = tempfile::tempdir().unwrap();
  let live = root.path().join("live");
  let undo = root.path().join("live.json");
  let tmp = root.path().join(".restore");
  fs::write(&live, b"original").unwrap();
  fs::set_permissions(&live, fs::Permissions::from_mode(0o600)).unwrap();
  copy_snapshot(&live, &undo).unwrap();
  fs::write(&live, b"partial").unwrap();
  assert_eq!(
    copy_snapshot(&live, &undo).unwrap_err().kind(),
    std::io::ErrorKind::AlreadyExists
  );
  fs::write(&tmp, b"interrupted").unwrap();
  let failed = restore_file(root.path(), "live", &live, |_, destination| {
    fs::File::create_new(destination)?;
    Err(std::io::Error::other("injected copy failure"))
  });
  assert_eq!(failed.unwrap_err().to_string(), "injected copy failure");
  assert!(!tmp.exists());
  assert_eq!(fs::read(&live).unwrap(), b"partial");
  for _ in 0..2 {
    restore_file(root.path(), "live", &live, copy_snapshot).unwrap();
    assert_eq!(fs::read(&live).unwrap(), b"original");
    assert_eq!(
      fs::metadata(&live).unwrap().permissions().mode() & 0o777,
      0o600
    );
  }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn missing_batch_target_cannot_commit_only_the_stock_change() {
  use crate::provider::Storage;
  use serde_json::json;

  let root = tempfile::tempdir().unwrap();
  let db = JsonProvider::new(root.path()).await.unwrap();
  let original = db
    .insert("lots", json!({"id":"tea","quantity":3}))
    .await
    .unwrap();
  let names = ["lots", "events"];
  let rejected = db
    .edit_batch(&names, |rows| {
      rows.get_mut("lots").unwrap()[0]["quantity"] = json!(2);
      rows.remove("events");
      Ok(())
    })
    .await;
  assert!(
    matches!(rejected, Err(OrmError::InvalidInput(_))),
    "{rejected:?}"
  );
  assert_eq!(
    db.find_by_id("lots", "tea").await.unwrap(),
    Some(original.clone())
  );
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert_eq!(db.find_by_id("lots", "tea").await.unwrap(), Some(original));
  assert_eq!(db.count("events", None).await.unwrap(), 0);

  let adjust = |rows: &mut BTreeMap<String, Vec<Value>>| {
    let lot = &mut rows.get_mut("lots").unwrap()[0];
    if lot["quantity"] == 2 {
      return Ok(false);
    }
    lot["quantity"] = json!(2);
    rows
      .get_mut("events")
      .unwrap()
      .push(json!({"id":"adjust","lot_id":"tea"}));
    Ok(true)
  };
  // Two callers with the same request may race. One wins, and the other
  // either sees a busy store or observes the already applied quantity.
  let peer = JsonProvider::new(root.path()).await.unwrap();
  let (first, second) = tokio::join!(
    db.edit_batch(&names, adjust),
    peer.edit_batch(&names, adjust)
  );
  let mut commits = 0;
  for result in [first, second] {
    match result {
      Ok(true) => commits += 1,
      Ok(false) => {}
      Err(OrmError::Transaction(message)) if message == "Store busy" => {}
      other => panic!("Unexpected batch result: {other:?}"),
    }
  }
  assert_eq!(commits, 1);
  drop(peer);
  drop(db);
  let db = JsonProvider::new(root.path()).await.unwrap();
  assert!(!db.edit_batch(&names, adjust).await.unwrap());
  assert_eq!(
    db.find_by_id("lots", "tea").await.unwrap().unwrap()["quantity"],
    2
  );
  assert_eq!(db.count("events", None).await.unwrap(), 1);
}
