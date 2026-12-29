// The store's process lock: one writer per folder, shared inside one process,
// released when the last provider drops.

use super::lock;
use super::provider::JsonProvider;
use super::{JsonProviderConfig, RootLockMode};

// Take the lock the way a second process would: a separate open of the lock
// file (`flock` conflicts between open file descriptions, not processes).
fn foreign_writer(root: &std::path::Path) -> std::fs::File {
  let file = lock::open_lock_file(root).expect("lock file");
  lock::try_lock_exclusive(&file).expect("the root is free");
  file
}

#[tokio::test]
async fn one_process_shares_one_lock_and_the_last_drop_releases_it() {
  let dir = tempfile::tempdir().unwrap();
  let first = JsonProvider::new(dir.path()).await.unwrap();
  let second = JsonProvider::new(dir.path()).await.unwrap();
  let kept = first.clone();
  drop(first);
  drop(second);
  // A clone still holds the one shared lock...
  let foreign = lock::open_lock_file(dir.path()).unwrap();
  assert!(
    lock::try_lock_exclusive(&foreign).is_err(),
    "an in-process clone must keep the store locked"
  );
  // ...and the last drop releases it.
  drop(kept);
  assert!(lock::try_lock_exclusive(&foreign).is_ok());
}

#[tokio::test]
async fn a_second_process_writer_is_refused_and_names_the_folder_and_holder() {
  let dir = tempfile::tempdir().unwrap();
  let foreign = foreign_writer(dir.path());
  std::fs::write(
    lock::lock_path(dir.path()),
    "pid 4242, com.tcs.probe (forge-runner)",
  )
  .unwrap();

  let error = match JsonProvider::new(dir.path()).await {
    Ok(_) => panic!("a second writer must be refused"),
    Err(error) => error,
  };
  let message = error.to_string();
  let folder = dir.path().canonicalize().unwrap();
  assert!(
    message.contains(&*folder.to_string_lossy()),
    "the refusal names the folder: {message}"
  );
  assert!(
    message.contains("pid 4242"),
    "the refusal names the running instance: {message}"
  );
  assert!(message.contains("refusing a second writer"), "{message}");

  // A read-only open keeps working while the foreign writer holds the root.
  let reader = JsonProvider::with_config(
    JsonProviderConfig::new(dir.path()).with_root_lock(RootLockMode::None),
  )
  .await
  .unwrap();
  drop(reader);

  // Released by the holder, the root is writable again.
  drop(foreign);
  JsonProvider::new(dir.path()).await.unwrap();
}

#[tokio::test]
async fn different_roots_do_not_conflict() {
  let one = tempfile::tempdir().unwrap();
  let two = tempfile::tempdir().unwrap();
  let _first = JsonProvider::new(one.path()).await.unwrap();
  let _second = JsonProvider::new(two.path()).await.unwrap();
}

// The shell claims the root for the whole run with this guard: a second
// process is refused until it drops.
#[test]
fn the_process_guard_claims_the_root_until_it_drops() {
  let dir = tempfile::tempdir().unwrap();
  let guard = super::lock_store_root(dir.path()).unwrap();
  let foreign = lock::open_lock_file(dir.path()).unwrap();
  assert!(lock::try_lock_exclusive(&foreign).is_err());
  drop(guard);
  assert!(lock::try_lock_exclusive(&foreign).is_ok());
}

#[cfg(unix)]
#[tokio::test]
async fn two_spellings_of_one_root_share_the_lock() {
  let dir = tempfile::tempdir().unwrap();
  let real = dir.path().join("app");
  std::fs::create_dir_all(&real).unwrap();
  let link = dir.path().join("bundle");
  std::os::unix::fs::symlink(&real, &link).unwrap();

  let held = JsonProvider::new(&real).await.unwrap();
  // The same folder through its dev link is one store, not a second writer.
  let alias = JsonProvider::new(&link).await.unwrap();
  drop(alias);
  drop(held);
}

#[test]
fn simultaneous_last_drop_and_reopen_never_refuses_the_same_process() {
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  std::thread::scope(|scope| {
    for _ in 0..4 {
      scope.spawn(move || {
        for _ in 0..300 {
          let guard = lock::lock_store_root(root).expect("local writer must share ownership");
          std::thread::yield_now();
          drop(guard);
        }
      });
    }
  });
  drop(foreign_writer(root));
}
