// Runtime configuration for `SyncStorage`.
//
// Everything app-specific is supplied here at runtime: the wrapper knows no
// app's collections, backend names or timestamp convention. Each field has a
// documented default used when the JSON configuration omits it.

use crate::error::{OrmError, OrmResult};
use crate::providers::sync::ConflictResolution;
use serde_json::Value;

// The collection (inside the local store) that keeps the durable outbox and
// the deletion tombstones. Pick one the app's own data never uses.
pub const DEFAULT_OUTBOX_COLLECTION: &str = "__sync_outbox";
// The field carrying a record's last-write time.
pub const DEFAULT_TIMESTAMP_FIELD: &str = "updated_at";
// The field that marks a journal entry as a deletion tombstone.
pub const DEFAULT_TOMBSTONE_MARKER: &str = "__tombstone";
// How many journal entries one drain round processes.
pub const DEFAULT_DRAIN_BATCH_SIZE: usize = 100;

// How the wrapper behaves on top of the injected local and remote stores.
//
// Defaults: outbox `__sync_outbox`, timestamp field `updated_at`, tombstone
// marker `__tombstone`, drain batch size 100, conflict resolution
// `LatestWins`, writes stamped with the timestamp field when they carry
// none, and no pull on read (`pull_on_read` off).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
  outbox_collection: String,
  timestamp_field: String,
  tombstone_marker: String,
  drain_batch_size: usize,
  conflict_resolution: ConflictResolution,
  stamp_writes: bool,
  pull_on_read: bool,
}

impl Default for SyncConfig {
  fn default() -> Self {
    Self {
      outbox_collection: DEFAULT_OUTBOX_COLLECTION.to_string(),
      timestamp_field: DEFAULT_TIMESTAMP_FIELD.to_string(),
      tombstone_marker: DEFAULT_TOMBSTONE_MARKER.to_string(),
      drain_batch_size: DEFAULT_DRAIN_BATCH_SIZE,
      conflict_resolution: ConflictResolution::LatestWins,
      stamp_writes: true,
      pull_on_read: false,
    }
  }
}

impl SyncConfig {
  pub fn new() -> Self {
    Self::default()
  }

  // Where the outbox and the tombstones live inside the local store.
  pub fn with_outbox_collection(mut self, collection: impl Into<String>) -> Self {
    self.outbox_collection = collection.into();
    self
  }

  // Which record field orders copies (last-write-wins, tombstones).
  pub fn with_timestamp_field(mut self, field: impl Into<String>) -> Self {
    self.timestamp_field = field.into();
    self
  }

  // Which field marks an outbox entry as a deletion tombstone.
  pub fn with_tombstone_marker(mut self, marker: impl Into<String>) -> Self {
    self.tombstone_marker = marker.into();
    self
  }

  // How many outbox entries one drain round handles.
  pub fn with_drain_batch_size(mut self, size: usize) -> Self {
    self.drain_batch_size = size;
    self
  }

  pub fn with_conflict_resolution(mut self, resolution: ConflictResolution) -> Self {
    self.conflict_resolution = resolution;
    self
  }

  // Whether a write that carries no timestamp gets one (the current time)
  // before it is stored and queued. A caller-supplied timestamp is kept.
  pub fn with_stamp_writes(mut self, stamp: bool) -> Self {
    self.stamp_writes = stamp;
    self
  }

  // Whether the first read of a collection pulls it from the remote before
  // answering. Off by default: pulling is then explicit (`pull`/`pull_all`).
  pub fn with_pull_on_read(mut self, pull: bool) -> Self {
    self.pull_on_read = pull;
    self
  }

  pub fn outbox_collection(&self) -> &str {
    &self.outbox_collection
  }

  pub fn timestamp_field(&self) -> &str {
    &self.timestamp_field
  }

  pub fn tombstone_marker(&self) -> &str {
    &self.tombstone_marker
  }

  pub fn drain_batch_size(&self) -> usize {
    self.drain_batch_size
  }

  pub fn conflict_resolution(&self) -> ConflictResolution {
    self.conflict_resolution
  }

  pub fn stamp_writes(&self) -> bool {
    self.stamp_writes
  }

  pub fn pull_on_read(&self) -> bool {
    self.pull_on_read
  }

  pub(crate) fn validate(&self) -> OrmResult<()> {
    for (field, value) in [
      ("outbox_collection", &self.outbox_collection),
      ("timestamp_field", &self.timestamp_field),
      ("tombstone_marker", &self.tombstone_marker),
    ] {
      if value.trim().is_empty() {
        return Err(OrmError::Validation(format!(
          "sync config '{field}' must not be empty"
        )));
      }
    }
    if self.drain_batch_size == 0 {
      return Err(OrmError::Validation(
        "sync config 'drain_batch_size' must be greater than 0".to_string(),
      ));
    }
    Ok(())
  }

  // Parse the JSON an app ships or builds at runtime:
  //
  //   {
  //     "outbox_collection": "__sync_outbox",
  //     "timestamp_field": "updated_at",
  //     "tombstone_marker": "__tombstone",
  //     "drain_batch_size": 100,
  //     "conflict_resolution": "latest_wins",
  //     "stamp_writes": true,
  //     "pull_on_read": false
  //   }
  //
  // Every field is optional; omitted fields keep their defaults. Unknown
  // fields are ignored so a newer configuration still loads here.
  pub fn from_json(value: &Value) -> OrmResult<Self> {
    let object = value
      .as_object()
      .ok_or_else(|| OrmError::Validation("sync config must be a JSON object".to_string()))?;
    let mut config = Self::new();
    if let Some(collection) = object.get("outbox_collection") {
      config.outbox_collection = name(collection, "outbox_collection")?;
    }
    if let Some(field) = object.get("timestamp_field") {
      config.timestamp_field = name(field, "timestamp_field")?;
    }
    if let Some(marker) = object.get("tombstone_marker") {
      config.tombstone_marker = name(marker, "tombstone_marker")?;
    }
    if let Some(size) = object.get("drain_batch_size") {
      let size = size.as_u64().ok_or_else(|| {
        OrmError::Validation("sync config 'drain_batch_size' must be an integer".to_string())
      })?;
      config.drain_batch_size = usize::try_from(size).map_err(|_| {
        OrmError::Validation("sync config 'drain_batch_size' is too large".to_string())
      })?;
    }
    if let Some(resolution) = object.get("conflict_resolution") {
      config.conflict_resolution = conflict_resolution(resolution)?;
    }
    if let Some(stamp) = object.get("stamp_writes") {
      config.stamp_writes = stamp.as_bool().ok_or_else(|| {
        OrmError::Validation("sync config 'stamp_writes' must be a boolean".to_string())
      })?;
    }
    if let Some(pull) = object.get("pull_on_read") {
      config.pull_on_read = pull.as_bool().ok_or_else(|| {
        OrmError::Validation("sync config 'pull_on_read' must be a boolean".to_string())
      })?;
    }
    config.validate()?;
    Ok(config)
  }
}

fn name(value: &Value, field: &str) -> OrmResult<String> {
  value
    .as_str()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .ok_or_else(|| {
      OrmError::Validation(format!("sync config '{field}' must be a non-empty string"))
    })
}

fn conflict_resolution(value: &Value) -> OrmResult<ConflictResolution> {
  match value.as_str() {
    Some("prefer_source") => Ok(ConflictResolution::PreferSource),
    Some("prefer_target") => Ok(ConflictResolution::PreferTarget),
    Some("latest_wins") => Ok(ConflictResolution::LatestWins),
    _ => Err(OrmError::Validation(
      "sync config 'conflict_resolution' must be one of \
       \"prefer_source\", \"prefer_target\" or \"latest_wins\""
        .to_string(),
    )),
  }
}
