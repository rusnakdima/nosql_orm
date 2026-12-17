use super::types::{
  StructureManifest, StructureMode, StructureSeverity, StructureViolation, StructureViolationCode,
};
// Part of the structure-manifest module: `mod.rs` holds the manifest
// documentation (shape, semantics and validation rules); this file only
// implements its share of it.
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

// Wire format version. One family only; a different major version is an error.

// Validation core
// ─────────────────────────────────────────────────────────────────────────────

fn violation(
  code: StructureViolationCode,
  collection: &str,
  record: &str,
  field: Option<&str>,
  message: impl Into<String>,
) -> StructureViolation {
  StructureViolation {
    code,
    collection: collection.to_string(),
    record: record.to_string(),
    field: field.map(str::to_string),
    message: message.into(),
    severity: match code {
      StructureViolationCode::TransitiveDependency => StructureSeverity::Warning,
      _ => StructureSeverity::Error,
    },
  }
}

fn pk_component(value: &Value) -> Option<String> {
  match value {
    Value::String(s) => Some(s.clone()),
    Value::Number(n) => Some(n.to_string()),
    Value::Bool(b) => Some(b.to_string()),
    _ => None,
  }
}

fn record_label(record: &Value, pk: &[String], index: usize) -> String {
  if pk.len() == 1 {
    if let Some(s) = record.get(&pk[0]).and_then(pk_component) {
      return s;
    }
  }
  format!("index:{}", index)
}

fn type_matches(declared: &str, value: &Value) -> bool {
  let declared = declared.trim();
  let (base, array) = match declared.strip_suffix("[]") {
    Some(rest) => (rest.trim(), true),
    None => (declared, false),
  };
  if array {
    return value
      .as_array()
      .is_some_and(|items| items.iter().all(|item| type_matches(base, item)));
  }
  match base {
    "string" | "str" | "date" | "datetime" | "relation" | "id" | "enum" => value.is_string(),
    "int" | "integer" => value.is_i64() || value.is_u64(),
    "number" | "float" | "decimal" => value.is_number(),
    "bool" | "boolean" => value.is_boolean(),
    "array" | "list" => value.is_array(),
    "object" | "map" => value.is_object(),
    // `json` (and unknown names) are advisory: never reject existing content.
    _ => true,
  }
}

fn ref_parts(reference: &str) -> Option<(&str, &str)> {
  reference.split_once('.')
}

fn check_fk(
  collections: &BTreeMap<String, Vec<Value>>,
  reference: &str,
  value: &Value,
  collection: &str,
  record: &str,
  field: &str,
  out: &mut Vec<StructureViolation>,
) {
  let Some((target_collection, target_field)) = ref_parts(reference) else {
    out.push(violation(
      StructureViolationCode::BrokenForeignKey,
      collection,
      record,
      Some(field),
      format!("malformed ref '{}' (expected collection.field)", reference),
    ));
    return;
  };
  // A collection absent from the snapshot cannot be verified — fail open.
  let Some(targets) = collections.get(target_collection) else {
    return;
  };
  let candidates: Vec<&Value> = if let Some(array) = value.as_array() {
    array.iter().collect()
  } else {
    vec![value]
  };
  for candidate in candidates {
    let Some(key) = pk_component(candidate) else {
      continue;
    };
    if !targets.iter().any(|doc| {
      doc
        .get(target_field)
        .and_then(pk_component)
        .is_some_and(|found| found == key)
    }) {
      out.push(violation(
        StructureViolationCode::BrokenForeignKey,
        collection,
        record,
        Some(field),
        format!(
          "'{}' does not resolve in {}.{}",
          key, target_collection, target_field
        ),
      ));
    }
  }
}

fn check_unique(
  records: &[Value],
  fields: &[String],
  pk: &[String],
  collection: &str,
  label: Option<&str>,
  out: &mut Vec<StructureViolation>,
) {
  let mut seen: HashMap<Vec<String>, String> = HashMap::new();
  for (index, record) in records.iter().enumerate() {
    let mut key = Vec::with_capacity(fields.len());
    let mut complete = true;
    for field in fields {
      match record
        .get(field)
        .and_then(|v| if v.is_null() { None } else { pk_component(v) })
      {
        Some(part) => key.push(part),
        None => {
          complete = false;
          break;
        }
      }
    }
    if !complete {
      continue;
    }
    let label = label
      .map(str::to_string)
      .unwrap_or_else(|| record_label(record, pk, index));
    if let Some(previous) = seen.insert(key.clone(), label.clone()) {
      out.push(violation(
        StructureViolationCode::UniqueViolation,
        collection,
        &label,
        Some(&fields.join("+")),
        format!(
          "value {} duplicates record '{}' on unique constraint [{}]",
          key.join("|"),
          previous,
          fields.join(", ")
        ),
      ));
    }
  }
}

fn derived_parts(derived: &str) -> Option<(&str, &str)> {
  let inner = derived
    .strip_prefix("count(")
    .and_then(|rest| rest.strip_suffix(')'))?;
  ref_parts(inner.trim())
}

// Validate every declared collection present in `collections`.
//
// Pure: no I/O, no provider calls. Both `forge::verify` and the JSON/Mongo
// providers call this exact function, which is what guarantees consistency.
pub fn validate_records(
  manifest: &StructureManifest,
  collections: &BTreeMap<String, Vec<Value>>,
) -> Vec<StructureViolation> {
  let mut out = Vec::new();

  for (name, structure) in &manifest.collections {
    let Some(records) = collections.get(name) else {
      continue; // collection not shipped — nothing to check
    };
    let pk = &structure.primary_key;

    // A derived field is a 3NF smell regardless of whether its cached value is
    // correct. Report it once per declaration, not once per record.
    for (field, fs) in &structure.fields {
      if fs.derived.is_some() {
        out.push(violation(
          StructureViolationCode::TransitiveDependency,
          name,
          "<collection>",
          Some(field),
          format!(
            "field '{}' is a denormalized cache ('{}'); 3NF would recompute it",
            field,
            fs.derived.as_deref().unwrap_or("")
          ),
        ));
      }
    }

    let mut seen_pk: HashMap<Vec<String>, String> = HashMap::new();
    let mut child_owners: HashMap<(String, String), String> = HashMap::new();

    for (index, record) in records.iter().enumerate() {
      let label = record_label(record, pk, index);

      // Primary key: presence, then duplicate detection.
      if !pk.is_empty() {
        let mut key = Vec::with_capacity(pk.len());
        let mut missing: Option<&str> = None;
        for field in pk {
          match record
            .get(field)
            .and_then(|v| if v.is_null() { None } else { pk_component(v) })
          {
            Some(part) => key.push(part),
            None => {
              missing = Some(field);
              break;
            }
          }
        }
        if let Some(field) = missing {
          out.push(violation(
            StructureViolationCode::MissingRequired,
            name,
            &label,
            Some(field),
            "primary key field is missing or null".to_string(),
          ));
        } else if let Some(previous) = seen_pk.insert(key.clone(), label.clone()) {
          out.push(violation(
            StructureViolationCode::DuplicatePrimaryKey,
            name,
            &label,
            Some(&pk.join("+")),
            format!(
              "primary key [{}] = {} duplicates record '{}'",
              pk.join(", "),
              key.join("|"),
              previous
            ),
          ));
        }
      }

      // Field-level checks.
      for (field, fs) in &structure.fields {
        let value = record.get(field).filter(|v| !v.is_null());
        match value {
          None => {
            if fs.required || (!pk.is_empty() && pk.contains(field)) {
              // PK-missing is already reported above; avoid the double report.
              if !(!pk.is_empty() && pk.contains(field)) {
                out.push(violation(
                  StructureViolationCode::MissingRequired,
                  name,
                  &label,
                  Some(field),
                  "required field is missing or null".to_string(),
                ));
              }
            }
          }
          Some(value) => {
            if let Some(declared) = &fs.field_type {
              if !type_matches(declared, value) {
                out.push(violation(
                  StructureViolationCode::TypeMismatch,
                  name,
                  &label,
                  Some(field),
                  format!("expected type '{}'", declared),
                ));
              }
            }
            if let Some(enum_name) = &fs.enum_name {
              if let Some(allowed) = manifest.enums.get(enum_name) {
                let values: Vec<&Value> = if let Some(array) = value.as_array() {
                  array.iter().collect()
                } else {
                  vec![value]
                };
                for item in values {
                  if !item.is_string() || !allowed.iter().any(|v| v == item) {
                    out.push(violation(
                      StructureViolationCode::EnumViolation,
                      name,
                      &label,
                      Some(field),
                      format!("value {} is not in enum '{}'", item, enum_name),
                    ));
                  }
                }
              }
            }
            if let Some(reference) = &fs.reference {
              check_fk(collections, reference, value, name, &label, field, &mut out);
            }
            if let Some(derived) = &fs.derived {
              if let Some((child_collection, child_field)) = derived_parts(derived) {
                if let Some(children) = collections.get(child_collection) {
                  let parent_key = if pk.len() == 1 {
                    record.get(&pk[0]).and_then(pk_component)
                  } else {
                    None
                  };
                  if let Some(parent_key) = parent_key {
                    let actual = children
                      .iter()
                      .filter(|child| {
                        child
                          .get(child_field)
                          .and_then(pk_component)
                          .is_some_and(|v| v == parent_key)
                      })
                      .count() as f64;
                    let cached = value.as_f64();
                    if cached.is_some_and(|cached| (cached - actual).abs() > f64::EPSILON) {
                      out.push(violation(
                        StructureViolationCode::DerivedStale,
                        name,
                        &label,
                        Some(field),
                        format!(
                          "cached value {} but {}.{} has {} matching records",
                          value, child_collection, child_field, actual
                        ),
                      ));
                    }
                  }
                }
              }
            }
          }
        }
      }

      // Repeating groups stored inside the parent record.
      for forbidden in &structure.forbidden_repeating_groups {
        let field = forbidden.strip_suffix("[]").unwrap_or(forbidden);
        if let Some(value) = record.get(field) {
          let non_empty = value.as_array().is_some_and(|array| !array.is_empty())
            || value.as_object().is_some_and(|map| !map.is_empty());
          if non_empty {
            out.push(violation(
              StructureViolationCode::ForbiddenRepeatingGroup,
              name,
              &label,
              Some(field),
              format!(
                "'{}' embeds a repeating group; use a child collection ({})",
                field,
                if structure.replacement_collections.is_empty() {
                  "see manifest".to_string()
                } else {
                  structure.replacement_collections.join(", ")
                }
              ),
            ));
          }
        }
      }

      // Owned children: the same child must not be embedded under two parents.
      for child in &structure.owned_children {
        let Some(parent_field) = &child.parent_field else {
          continue;
        };
        let Some(array) = record.get(parent_field).and_then(Value::as_array) else {
          continue;
        };
        let child_pk = manifest
          .collections
          .get(&child.collection)
          .map(|c| c.primary_key.clone())
          .unwrap_or_else(|| vec!["id".to_string()]);
        for item in array {
          let key = if child_pk.len() == 1 {
            // Parent arrays may hold bare PK values ("c1") or child objects
            // ({"id":"c1"}); canonical content uses both shapes.
            if item.is_string() || item.is_number() {
              pk_component(item)
            } else {
              item.get(&child_pk[0]).and_then(pk_component)
            }
          } else {
            None
          };
          let Some(key) = key else { continue };
          let map_key = (child.collection.clone(), key.clone());
          if let Some(previous) = child_owners.get(&map_key) {
            if previous != &label {
              out.push(violation(
                StructureViolationCode::DuplicatedOwnedChild,
                name,
                &label,
                Some(parent_field),
                format!(
                  "child '{}' of '{}' is also embedded under parent '{}'",
                  key, child.collection, previous
                ),
              ));
            }
          } else {
            child_owners.insert(map_key, label.clone());
          }
        }
      }
    }

    // Collection-level unique constraints (after the record loop so that a
    // duplicate is always the *second* record we see).
    for (field, fs) in &structure.fields {
      if fs.unique {
        check_unique(
          records,
          std::slice::from_ref(field),
          pk,
          name,
          None,
          &mut out,
        );
      }
    }
    for constraint in &structure.unique {
      check_unique(records, &constraint.fields, pk, name, None, &mut out);
    }
  }

  if manifest.mode == StructureMode::Strict {
    for finding in &mut out {
      finding.severity = StructureSeverity::Error;
    }
  }

  out
}

// Convenience: only the Error-severity findings.
pub fn blocking_violations(findings: &[StructureViolation]) -> Vec<&StructureViolation> {
  findings
    .iter()
    .filter(|v| v.severity == StructureSeverity::Error)
    .collect()
}

// Convert findings into a deduplicated set of collection names.
pub fn affected_collections(findings: &[StructureViolation]) -> HashSet<String> {
  findings.iter().map(|v| v.collection.clone()).collect()
}
