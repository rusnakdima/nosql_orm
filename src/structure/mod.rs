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

// Wire format version. One family only; a different major version is an error.

mod manifest;
mod records;
mod types;

pub use records::{affected_collections, blocking_violations, validate_records};
pub use types::*;

#[cfg(test)]
mod tests;
