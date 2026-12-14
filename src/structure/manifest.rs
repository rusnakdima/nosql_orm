use super::types::{CollectionStructure, StructureError, StructureManifest};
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
use std::path::Path;

use crate::nosql_index::NosqlIndex;

// Wire format version. One family only; a different major version is an error.

impl StructureManifest {
  pub fn parse(json: &str) -> Result<Self, StructureError> {
    let manifest: Self =
      serde_json::from_str(json).map_err(|e| StructureError::Parse(e.to_string()))?;
    manifest.validate()?;
    Ok(manifest)
  }

  pub fn load(path: &Path) -> Result<Self, StructureError> {
    let text = std::fs::read_to_string(path)
      .map_err(|e| StructureError::Io(format!("{}: {}", path.display(), e)))?;
    Self::parse(&text)
  }

  // Version check and basic referential sanity of the manifest itself.
  pub fn validate(&self) -> Result<(), StructureError> {
    let parts: Vec<&str> = self.schema_version.split('.').collect();
    if parts.len() != 3
      || parts
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
      return Err(StructureError::UnsupportedVersion(
        self.schema_version.clone(),
      ));
    }
    let major: u32 = parts[0]
      .parse()
      .map_err(|_| StructureError::UnsupportedVersion(self.schema_version.clone()))?;
    if major != 1 {
      return Err(StructureError::UnsupportedVersion(
        self.schema_version.clone(),
      ));
    }
    for (name, collection) in &self.collections {
      for field in &collection.primary_key {
        if !collection.fields.contains_key(field) {
          return Err(StructureError::InvalidManifest(format!(
            "{}.primary_key names undeclared field '{}'",
            name, field
          )));
        }
      }
      for constraint in &collection.unique {
        if constraint.fields.is_empty() {
          return Err(StructureError::InvalidManifest(format!(
            "{}.unique '{}' has no fields",
            name, constraint.name
          )));
        }
      }
      for child in &collection.owned_children {
        if !self.collections.contains_key(&child.collection) {
          return Err(StructureError::InvalidManifest(format!(
            "{}.owned_children names unknown collection '{}'",
            name, child.collection
          )));
        }
      }
    }
    for index in &self.indexes {
      if !self.collections.contains_key(&index.collection) {
        return Err(StructureError::InvalidManifest(format!(
          "index names unknown collection '{}'",
          index.collection
        )));
      }
    }
    Ok(())
  }

  pub fn collection(&self, name: &str) -> Option<&CollectionStructure> {
    self.collections.get(name)
  }

  // Field sets this manifest declares unique for a collection, including the
  // primary key and every named compound constraint. Used by provider writes.
  pub fn unique_field_sets(&self, collection: &str) -> Vec<Vec<String>> {
    let Some(cs) = self.collections.get(collection) else {
      return Vec::new();
    };
    let mut sets: Vec<Vec<String>> = Vec::new();
    if !cs.primary_key.is_empty() {
      sets.push(cs.primary_key.clone());
    }
    for (field, fs) in &cs.fields {
      if fs.unique && !sets.iter().any(|s| s.len() == 1 && s[0] == *field) {
        sets.push(vec![field.clone()]);
      }
    }
    for uc in &cs.unique {
      if !sets.contains(&uc.fields) {
        sets.push(uc.fields.clone());
      }
    }
    sets
  }

  // Convert manifest index declarations + unique constraints + PKs into the
  // provider-neutral `NosqlIndex` format used by both JSON and Mongo.
  pub fn index_declarations(&self) -> Vec<(String, NosqlIndex)> {
    let mut out = Vec::new();
    for index in &self.indexes {
      let fields: Vec<(&str, i32)> = index.fields.iter().map(|f| (f.as_str(), 1i32)).collect();
      let mut built = if fields.len() == 1 {
        NosqlIndex::single(fields[0].0, 1)
      } else {
        NosqlIndex::compound(&fields)
      };
      if let Some(name) = &index.name {
        built = built.name(name);
      }
      if index.unique {
        built = built.unique();
      }
      out.push((index.collection.clone(), built));
    }
    for (name, cs) in &self.collections {
      if !cs.primary_key.is_empty() {
        let fields: Vec<(&str, i32)> = cs.primary_key.iter().map(|f| (f.as_str(), 1i32)).collect();
        let built = if fields.len() == 1 {
          NosqlIndex::single(fields[0].0, 1)
        } else {
          NosqlIndex::compound(&fields)
        };
        out.push((name.clone(), built.unique().name(&format!("pk_{}", name))));
      }
      for uc in &cs.unique {
        let fields: Vec<(&str, i32)> = uc.fields.iter().map(|f| (f.as_str(), 1i32)).collect();
        let built = NosqlIndex::compound(&fields).unique().name(&uc.name);
        out.push((name.clone(), built));
      }
      for (field, fs) in &cs.fields {
        if fs.unique {
          out.push((
            name.clone(),
            NosqlIndex::single(field, 1)
              .unique()
              .name(&format!("uq_{}_{}", name, field)),
          ));
        }
      }
    }
    out
  }
}

// ─────────────────────────────────────────────────────────────────────────────
