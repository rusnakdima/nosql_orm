// The JSON store's exclusive process lock.
//
// One process owns a store folder: the provider caches each collection in
// memory and flushes the whole file, so a second process writing the same
// folder silently drops the first one's rows. A writable provider therefore
// holds an advisory `flock` on a lock file for as long as it lives.
//
// Two properties shape this module:
// - `flock` is tied to the open file description, so two opens of one file
//   conflict even inside one process. Many providers of one process read the
//   one boot store, and a process must never refuse itself: the registry below
//   hands out one shared lock per canonical root, so every in-process open
//   reuses the first one and the lock is released when the last provider drops.
// - The lock file must not live inside the store: an app directory holding it
//   would look non-empty to the dev app-data link, and the watcher would see
//   it. It lives in the temp dir, named by a stable hash of the canonical root.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::error::{OrmError, OrmResult};

// Weak::upgrade can fail before RootLock::drop starts. Keep the descriptor
// in the registry so a racing local opener can take over the same OS lock.
struct Entry {
  owner: Weak<RootLock>,
  #[cfg(unix)]
  owner_pid: u32,
  _file: File,
}

static REGISTRY: LazyLock<Mutex<HashMap<PathBuf, Entry>>> =
  LazyLock::new(|| Mutex::new(HashMap::new()));

// One held lock: the registry keeps a weak handle, every provider a strong one.
pub(super) struct RootLock {
  key: PathBuf,
  // Separate opens can overlap in one process. Give them one record view
  // and one set of writer locks. The shell's long-lived store guard alone
  // must not keep a discarded cache alive.
  cache: Mutex<Weak<super::provider::Records>>,
  pub(super) writes: super::provider::WriteLocks,
  pub(super) snapshot_gate: Arc<tokio::sync::RwLock<()>>,
}

impl RootLock {
  pub(super) fn records(&self) -> super::provider::Store {
    let mut slot = self
      .cache
      .lock()
      .unwrap_or_else(|poison| poison.into_inner());
    if let Some(cache) = slot.upgrade() {
      return cache;
    }
    let cache = super::provider::Store::default();
    *slot = Arc::downgrade(&cache);
    cache
  }
}

impl Drop for RootLock {
  fn drop(&mut self) {
    let mut registry = REGISTRY.lock().unwrap_or_else(|poison| poison.into_inner());
    // Never remove a successor installed while this destructor was waiting.
    if registry
      .get(&self.key)
      .is_some_and(|entry| std::ptr::eq(entry.owner.as_ptr(), self))
    {
      let entry = registry.remove(&self.key);
      // A fork concurrent with the final drop can retain the same open
      // file description until exec. Release our claim under the registry
      // mutex, before another local opener can create a new description.
      // A child dropping an inherited guard must never unlock its parent.
      #[cfg(unix)]
      if let Some(entry) = entry {
        if entry.owner_pid == std::process::id() {
          let _ = entry._file.unlock();
        }
      }
      #[cfg(not(unix))]
      drop(entry);
    }
  }
}

// The canonical spelling of a root: two names of one folder (a dev app-data
// link and the tree it points at) must share one lock.
fn canonical(root: &Path) -> PathBuf {
  std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

// FNV-1a: stable across processes and Rust versions, unlike DefaultHasher, so
// every process of this build names the same lock file.
fn fnv1a(bytes: &[u8]) -> u64 {
  let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
  for byte in bytes {
    hash ^= u64::from(*byte);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
  }
  hash
}

// The lock file one canonical root maps to. Shared with the tests so a test can
// hold the lock as a foreign process would.
pub(super) fn lock_path(root: &Path) -> PathBuf {
  let key = canonical(root);
  std::env::temp_dir().join(format!(
    "forge-json-store-{:016x}.lock",
    fnv1a(key.to_string_lossy().as_bytes())
  ))
}

#[cfg(unix)]
pub(super) fn try_lock_exclusive(file: &File) -> std::io::Result<()> {
  use std::os::unix::io::AsRawFd;

  extern "C" {
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
  }
  const LOCK_EX: std::ffi::c_int = 2;
  const LOCK_NB: std::ffi::c_int = 4;
  // SAFETY: `file` owns a valid descriptor for the duration of the call.
  let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
  if rc == 0 {
    Ok(())
  } else {
    Err(std::io::Error::last_os_error())
  }
}

// No advisory file lock off unix: the documented contract stays a contract,
// and the platform builds this workspace targets (Linux, Android) are unix.
#[cfg(not(unix))]
pub(super) fn try_lock_exclusive(_file: &File) -> std::io::Result<()> {
  Ok(())
}

// Open the lock file for one root without the provider registry: the shape a
// second process has.
pub(super) fn open_lock_file(root: &Path) -> std::io::Result<File> {
  OpenOptions::new()
    .read(true)
    .write(true)
    .create(true)
    .truncate(false)
    .open(lock_path(root))
}

// Who holds the lock, as the refusal message names them.
fn holder(file: &Path) -> String {
  let recorded = std::fs::read_to_string(file).unwrap_or_default();
  let recorded = recorded.trim();
  if recorded.is_empty() {
    "another forge instance".to_string()
  } else {
    format!("another forge instance ({recorded})")
  }
}

// A process-lifetime claim on one store root: the shell holds it for the whole
// run, so a second writer is refused at boot instead of racing this one.
pub struct StoreRootGuard {
  _lock: Arc<RootLock>,
}

// Claim `root` for this process until the guard drops. In-process opens share
// the same lock; another process is refused with the holder named.
pub fn lock_store_root(root: &Path) -> OrmResult<StoreRootGuard> {
  Ok(StoreRootGuard {
    _lock: acquire(root)?,
  })
}

// The lock for `root`, taking it on first use in this process.
pub(super) fn acquire(root: &Path) -> OrmResult<Arc<RootLock>> {
  let key = canonical(root);
  let mut registry = REGISTRY.lock().unwrap_or_else(|poison| poison.into_inner());
  let new_owner = || {
    Arc::new(RootLock {
      key: key.clone(),
      cache: Mutex::default(),
      writes: Default::default(),
      snapshot_gate: Default::default(),
    })
  };
  if let Some(entry) = registry.get_mut(&key) {
    if let Some(existing) = entry.owner.upgrade() {
      return Ok(existing);
    }
    let lock = new_owner();
    entry.owner = Arc::downgrade(&lock);
    return Ok(lock);
  }

  let path = lock_path(&key);
  let mut file = open_lock_file(&key).map_err(|error| {
    OrmError::Io(std::io::Error::new(
      error.kind(),
      format!("JSON store lock '{}': {}", path.display(), error),
    ))
  })?;
  if let Err(error) = try_lock_exclusive(&file) {
    let holder = holder(&path);
    return Err(OrmError::Io(std::io::Error::new(
      ErrorKind::WouldBlock,
      format!(
        "JSON store '{}' is already open for writing by {}; refusing a second \
         writer so neither instance loses data — stop the running instance first \
         (lock '{}': {})",
        key.display(),
        holder,
        path.display(),
        error
      ),
    )));
  }

  let bundle = std::env::var("FORGE_BUNDLE_ID").unwrap_or_default();
  let exe = std::env::current_exe()
    .ok()
    .and_then(|path| {
      path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    })
    .unwrap_or_default();
  let info = if bundle.is_empty() {
    format!("pid {}, {}", std::process::id(), exe)
  } else {
    format!("pid {}, {} ({})", std::process::id(), bundle, exe)
  };
  let _ = file.set_len(0);
  let _ = file.write_all(info.as_bytes());
  let _ = file.flush();

  let lock = new_owner();
  registry.insert(
    key,
    Entry {
      owner: Arc::downgrade(&lock),
      #[cfg(unix)]
      owner_pid: std::process::id(),
      _file: file,
    },
  );
  Ok(lock)
}

#[cfg(all(test, unix))]
#[path = "tests/descriptor.rs"]
mod descriptor;
