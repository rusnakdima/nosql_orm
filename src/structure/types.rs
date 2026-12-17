// Part of the structure-manifest module: `mod.rs` holds the manifest
// documentation (shape, semantics and validation rules); this file only
// implements its share of it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

// Wire format version. One family only; a different major version is an error.

pub const STRUCTURE_SCHEMA_VERSION: &str = "1.0.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StructureMode {
  #[default]
  Report,
  Strict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StructureSeverity {
  Error,
  Warning,
}

impl StructureSeverity {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Error => "error",
      Self::Warning => "warning",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructureViolationCode {
  DuplicatePrimaryKey,
  MissingRequired,
  BrokenForeignKey,
  UniqueViolation,
  TypeMismatch,
  EnumViolation,
  ForbiddenRepeatingGroup,
  DuplicatedOwnedChild,
  TransitiveDependency,
  DerivedStale,
}

impl StructureViolationCode {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::DuplicatePrimaryKey => "duplicate_pk",
      Self::MissingRequired => "missing_required",
      Self::BrokenForeignKey => "broken_fk",
      Self::UniqueViolation => "unique_violation",
      Self::TypeMismatch => "type_mismatch",
      Self::EnumViolation => "enum_violation",
      Self::ForbiddenRepeatingGroup => "forbidden_repeating_group",
      Self::DuplicatedOwnedChild => "duplicated_owned_child",
      Self::TransitiveDependency => "transitive_dependency",
      Self::DerivedStale => "derived_stale",
    }
  }
}

// A structured, machine-readable validation finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureViolation {
  pub code: StructureViolationCode,
  pub collection: String,
  // Primary-key value of the offending record, or `index:N` when it has none.
  pub record: String,
  pub field: Option<String>,
  pub message: String,
  pub severity: StructureSeverity,
}

impl fmt::Display for StructureViolation {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(
      f,
      "{}: {} [{}.{}] {}",
      self.severity.as_str(),
      self.code.as_str(),
      self.collection,
      self.record,
      self.message
    )
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructureError {
  Io(String),
  Parse(String),
  InvalidManifest(String),
  UnsupportedVersion(String),
}

impl fmt::Display for StructureError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Io(m) => write!(f, "structure manifest I/O error: {}", m),
      Self::Parse(m) => write!(f, "structure manifest parse error: {}", m),
      Self::InvalidManifest(m) => write!(f, "invalid structure manifest: {}", m),
      Self::UnsupportedVersion(m) => write!(f, "unsupported structure schema version: {}", m),
    }
  }
}

impl std::error::Error for StructureError {}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StructureManifest {
  #[serde(default = "default_schema_version")]
  pub schema_version: String,
  #[serde(default)]
  pub kind: Option<String>,
  #[serde(default)]
  pub mode: StructureMode,
  #[serde(default)]
  pub collections: BTreeMap<String, CollectionStructure>,
  #[serde(default)]
  pub enums: BTreeMap<String, Vec<String>>,
  #[serde(default)]
  pub indexes: Vec<IndexDeclaration>,
}

fn default_schema_version() -> String {
  STRUCTURE_SCHEMA_VERSION.to_string()
}

// Parse and validate a JSON manifest document.
pub fn parse_manifest(json: &str) -> Result<StructureManifest, StructureError> {
  StructureManifest::parse(json)
}

// Load and validate a manifest file from disk.
pub fn load_manifest(path: &Path) -> Result<StructureManifest, StructureError> {
  StructureManifest::load(path)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CollectionStructure {
  // Filename holding the record array, relative to the content root.
  #[serde(default)]
  pub source: Option<String>,
  #[serde(default)]
  pub primary_key: Vec<String>,
  #[serde(default)]
  pub fields: BTreeMap<String, FieldStructure>,
  #[serde(default)]
  pub unique: Vec<UniqueConstraint>,
  #[serde(default)]
  pub owned_children: Vec<OwnedChild>,
  #[serde(default)]
  pub forbidden_repeating_groups: Vec<String>,
  #[serde(default)]
  pub replacement_collections: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FieldStructure {
  #[serde(default, rename = "type")]
  pub field_type: Option<String>,
  #[serde(default)]
  pub required: bool,
  #[serde(default)]
  pub unique: bool,
  #[serde(default, rename = "enum")]
  pub enum_name: Option<String>,
  #[serde(default, rename = "ref")]
  pub reference: Option<String>,
  #[serde(default)]
  pub on_delete: Option<String>,
  #[serde(default)]
  pub derived: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UniqueConstraint {
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub fields: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OwnedChild {
  pub collection: String,
  // Field on the child pointing back at this collection's PK.
  pub via: String,
  // Optional array field on the parent holding child PKs.
  #[serde(default)]
  pub parent_field: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexDeclaration {
  pub collection: String,
  #[serde(default)]
  pub name: Option<String>,
  #[serde(default)]
  pub fields: Vec<String>,
  #[serde(default)]
  pub unique: bool,
}
