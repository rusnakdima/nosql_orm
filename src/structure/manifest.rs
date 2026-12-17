use super::types::{CollectionStructure, StructureError, StructureManifest};
// Part of the structure-manifest module: `mod.rs` holds the manifest
// documentation (shape, semantics and validation rules); this file only
// implements its share of it.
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
