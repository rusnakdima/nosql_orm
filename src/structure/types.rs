// Versioned, machine-readable structure manifest for JSON collections.
//
// This module is the single source of truth for the "3NF-style" contract the
// engine checks over canonical JSON / MongoDB collections. It is kept in the
// data layer (`nosql_orm`) so that both the engine validator (`forge::verify`)
// and the JSON/Mongo providers can use the exact same types and the exact same
// `validate_records` core — that is what makes the two providers consistent.
//
// # Manifest shape (canonical file: `schemas_db/forge/schema/collections.json`)
//
// ```json
// {
//   "schema_version": "1.0.0",
//   "kind": "forge.structure",
//   "mode": "report",
//   "collections": {
//     "tasks": {
//       "source": "tasks.json",
//       "primary_key": ["id"],
//       "fields": {
//         "id":            {"type": "string", "required": true, "unique": true},
//         "project_id":    {"type": "relation", "required": true, "ref": "projects.id"},
//         "status":        {"type": "string", "required": true, "enum": "TaskStatus"},
//         "subtasks_count":{"type": "int", "derived": "count(subtasks.task_id)"}
//       },
//       "unique": [{"name": "uq_tasks_title_per_project", "fields": ["project_id","title"]}],
//       "owned_children": [{"collection": "subtasks", "via": "task_id", "parent_field": "subtasks"}],
//       "forbidden_repeating_groups": ["assignees[]"],
//       "replacement_collections": ["project_assignees"]
//     }
//   },
//   "enums": {"TaskStatus": ["pending","completed","skipped","failed"]},
//   "indexes": [{"collection":"tasks","name":"idx_tasks_project","fields":["project_id"],"unique":false}]
// }
// ```
//
// Field semantics:
// * `type` — `string | int | number | bool | date | json | array | object |
//   relation`; a `[]` suffix (e.g. `relation[]`) means an array whose every
//   element matches the base type. Unknown type names fail open (advisory).
// * `required` — field must be present and non-null in every record.
// * `unique` — no two records may carry the same non-null value.
// * `ref` — foreign key, written `collection.field`; works for scalar and
//   array-valued fields (every element must resolve).
// * `enum` — name of a lookup array in the top-level `enums` map.
// * `derived` — `count(child_collection.child_field)` marks a denormalized
//   cache: a `transitive_dependency` warning is always reported, and the
//   cached value is compared with the recomputed count (`derived_stale`).
// * `on_delete` / `replacement_collections` are advisory metadata for
//   authors and tooling; the validator does not act on them.
//
// Collection semantics:
// * `primary_key` — compound PK allowed; an empty list means "use `id` if
//   present, otherwise no PK check" (backward compatible with old content).
// * `unique` — named compound unique constraints.
// * `owned_children` — the LEGITIMATE 1:N case: child records live in their own
//   collection keyed by `via` (a `ref` back to this collection). `parent_field`
//   names an optional array of child PKs on the parent; the same child PK
//   appearing under two parents is `duplicated_owned_child`.
// * `forbidden_repeating_groups` — fields that must NOT be arrays/objects of
//   embedded duplicates (the SQL repeating-group anti-pattern). The `[]`
//   suffix is optional when declaring them.
//
// `mode` is `report` by default: violations are structured data, reported by
// the caller, never fatal. `strict` escalates every warning to Error. Provider
// write paths always reject Error-severity violations; collections with no
// manifest entry keep their exact prior behavior.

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
