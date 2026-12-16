// Single-document JSON path API (M24, 2026-12-13).
//
// `Storage` is collection-addressed (insert/find/update by collection +
// id); authoring stores such as forge's `FileStore` are path-addressed
// (one JSON document per file: a registry, an entity, a page). This
// module is the reusable primitive for that shape: read/write/delete one
// JSON document at an explicit path, written atomically (sibling temp
// file + rename, parent created on write only).
//
// Dedup verdict (M24): forge's `core::io` doors stay for now — they have
// many live callers (bootstrap, verify, generation, `FileStore`), so the
// 2026-11-28 "zero-caller re-export" framing in DEFERRALS §(a) no longer
// holds and contracting them is not behavior-preserving. `core::io` keeps
// forge's canonical/pretty encodings; this store owns the plain pretty
// single-document door any crate can share. Migrating `FileStore`'s
// callers onto it incrementally is a follow-up, recorded in DEFERRALS.

use crate::error::{OrmError, OrmResult};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::Path;

// Path-addressed single JSON documents. All functions are synchronous —
// the callers this serves (authoring file stores) are synchronous, and
// one small file write does not need a runtime.
pub struct JsonDocumentStore;

impl JsonDocumentStore {
  // Read and parse the document at `path`. A missing file is
  // `OrmError::NotFound` (never silently created); malformed JSON is
  // `OrmError::Serialization`.
  pub fn read<T: DeserializeOwned>(path: &Path) -> OrmResult<T> {
    let text = std::fs::read_to_string(path).map_err(|error| {
      if error.kind() == std::io::ErrorKind::NotFound {
        OrmError::NotFound(path.display().to_string())
      } else {
        OrmError::Io(error)
      }
    })?;
    Ok(serde_json::from_str(&text)?)
  }

  // As [`read`](Self::read), but a missing file is `Ok(None)` — the
  // "absent means default" door registries and preferences use.
  pub fn read_if_present<T: DeserializeOwned>(path: &Path) -> OrmResult<Option<T>> {
    match Self::read(path) {
      Ok(value) => Ok(Some(value)),
      Err(OrmError::NotFound(_)) => Ok(None),
      Err(error) => Err(error),
    }
  }

  // Write `value` as pretty JSON, atomically: the parent directory is
  // created, a sibling temp file is written, then renamed over `path`,
  // so a reader never sees a half-written document.
  pub fn write<T: Serialize>(path: &Path, value: &T) -> OrmResult<()> {
    let text = serde_json::to_string_pretty(value)?;
    Self::write_text_atomic(path, &text)
  }

  // The atomic text primitive behind [`write`](Self::write), for callers
  // that already hold encoded text.
  pub fn write_text_atomic(path: &Path, text: &str) -> OrmResult<()> {
    if let Some(parent) = path.parent() {
      if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
      }
    }
    let tmp = Self::temp_path_for(path);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
  }

  // Delete the document at `path`; `Ok(true)` when a file was removed,
  // `Ok(false)` when there was nothing to remove.
  pub fn delete(path: &Path) -> OrmResult<bool> {
    match std::fs::remove_file(path) {
      Ok(()) => Ok(true),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
      Err(error) => Err(OrmError::Io(error)),
    }
  }

  pub fn exists(path: &Path) -> bool {
    path.exists()
  }

  fn temp_path_for(path: &Path) -> std::path::PathBuf {
    let name = path
      .file_name()
      .map(|n| n.to_string_lossy().into_owned())
      .unwrap_or_else(|| "output".to_string());
    let temp_name = format!(".{}.tmp", name);
    match path.parent() {
      Some(parent) if !parent.as_os_str().is_empty() => parent.join(temp_name),
      _ => std::path::PathBuf::from(temp_name),
    }
  }
}
