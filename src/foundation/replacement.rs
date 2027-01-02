//! A private sibling file for streaming a replacement. The old inode stays
//! reachable through an exclusive backup until the caller retires it.
use std::{
  fs::{self, File, OpenOptions, Permissions},
  io::{self, Read, Seek, Write},
  os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
  path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

// A concurrent fork can keep the same open file description alive until
// exec. Unlock explicitly on cancellation, setup errors and after activation.
// An inherited guard must never release its parent's lock.
struct LockedOriginal {
  file: File,
  owner_pid: u32,
}

impl Drop for LockedOriginal {
  fn drop(&mut self) {
    if self.owner_pid == std::process::id() {
      let _ = self.file.unlock();
    }
  }
}

pub struct Replacement {
  target: PathBuf,
  original: LockedOriginal,
  pending: PathBuf,
  file: File,
}

fn invalid() -> io::Error {
  io::Error::other("replacement requires an unchanged private regular file")
}

fn identity(file: &File, path: &Path) -> io::Result<()> {
  let old = file.metadata()?;
  let current = fs::symlink_metadata(path)?;
  if !current.is_file() || old.dev() != current.dev() || old.ino() != current.ino() {
    return Err(invalid());
  }
  Ok(())
}

impl Replacement {
  pub fn begin(target: &Path, prefix: &[u8]) -> io::Result<Self> {
    let parent = target.parent().ok_or_else(invalid)?;
    let owner = fs::metadata("/proc/self")?.uid();
    let dir = fs::metadata(parent)?;
    let source = fs::symlink_metadata(target)?;
    if owner == 0
      || !target.is_absolute()
      || target.canonicalize()? != target
      || !source.is_file()
      || source.uid() != owner
      || dir.uid() != owner
      || dir.mode() & 0o022 != 0
      || source.mode() & 0o6022 != 0
      || source.nlink() != 1
    {
      return Err(invalid());
    }
    let file = File::open(target)?;
    file.try_lock().map_err(io::Error::from)?;
    let mut original = LockedOriginal {
      file,
      owner_pid: std::process::id(),
    };
    identity(&original.file, target)?;
    let mut header = vec![0; prefix.len()];
    original.file.read_exact(&mut header)?;
    if header != prefix {
      return Err(invalid());
    }
    let pending = parent.join(format!(".{}.part", uuid::Uuid::new_v4()));
    let file = OpenOptions::new()
      .read(true)
      .write(true)
      .create_new(true)
      .mode(0o600)
      .open(&pending)?;
    Ok(Self {
      target: target.to_owned(),
      original,
      pending,
      file,
    })
  }

  pub fn append(&mut self, data: &[u8]) -> io::Result<()> {
    self.file.write_all(data)
  }

  /// Verify the stored bytes immediately before activating. A failed launch
  /// restores the old file. Never replace an existing backup.
  pub fn activate(
    mut self,
    backup: &Path,
    verify: impl FnOnce(&mut dyn Read) -> io::Result<()>,
    launch: impl FnOnce(&Path) -> io::Result<()>,
  ) -> io::Result<()> {
    if backup.parent() != self.target.parent() {
      return Err(invalid());
    }
    self.file.sync_all()?;
    self.file.rewind()?;
    verify(&mut self.file)?;
    identity(&self.original.file, &self.target)?;
    identity(&self.file, &self.pending)?;
    self.file.set_permissions(Permissions::from_mode(0o700))?;
    self.file.sync_all()?;
    let dir = File::open(self.target.parent().ok_or_else(invalid)?)?;
    let readonly = self.original.file.try_clone()?;
    fs::hard_link(&self.target, backup)?;
    if let Err(error) = dir
      .sync_all()
      .and_then(|_| fs::rename(&self.pending, &self.target))
    {
      fs::remove_file(backup)?;
      return Err(error);
    }
    // Close the writable handle before exec. Keep the original locked through launch.
    self.file = readonly;
    if let Err(error) = dir.sync_all().and_then(|_| launch(&self.target)) {
      identity(&self.original.file, backup)?;
      fs::rename(backup, &self.target)?;
      dir.sync_all()?;
      return Err(error);
    }
    Ok(())
  }
}

impl Drop for Replacement {
  fn drop(&mut self) {
    if identity(&self.file, &self.pending).is_ok() {
      let _ = fs::remove_file(&self.pending);
    }
  }
}
