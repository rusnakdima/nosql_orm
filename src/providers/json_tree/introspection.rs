use async_trait::async_trait;
use std::collections::HashMap;

use crate::admin_types::CollectionOptions;
use crate::error::{OrmError, OrmResult};
use crate::provider::{
  CollectionMeta, CollectionSchema, CollectionStats, FieldInfo, IndexInfo, SchemaIntrospection,
};

use super::JsonTreeProvider;

// SchemaIntrospection
#[async_trait]
impl SchemaIntrospection for JsonTreeProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let mut out = Vec::new();
    if self.base_dir.exists() {
      for entry in std::fs::read_dir(&self.base_dir).map_err(OrmError::Io)? {
        let entry = entry.map_err(OrmError::Io)?;
        if entry.path().is_dir() {
          if let Some(name) = entry.file_name().to_str() {
            // The count is the directory's own, not a placeholder zero.
            let mut visited = std::collections::HashSet::new();
            if let Ok(canonical) = std::fs::canonicalize(entry.path()) {
              visited.insert(canonical);
            }
            let document_count = self.count_documents(
              std::fs::read_dir(entry.path()).map_err(OrmError::Io)?,
              &mut visited,
            )?;
            out.push(CollectionMeta {
              name: name.to_string(),
              document_count,
              size_bytes: 0,
              created_at: None,
              updated_at: None,
            });
          }
        }
      }
    }
    Ok(out)
  }
  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let sample = r.get(collection).and_then(|v| v.first()).cloned();
    drop(r);
    match sample {
      Some(doc) => {
        let mut fields = HashMap::new();
        if let Some(obj) = doc.as_object() {
          for (k, v) in obj {
            fields.insert(
              k.clone(),
              FieldInfo {
                name: k.clone(),
                field_type: format!("{}", v),
                nullable: true,
                default_value: None,
              },
            );
          }
        }
        Ok(CollectionSchema {
          name: collection.to_string(),
          fields,
          indexes: vec![],
          options: CollectionOptions::default(),
        })
      }
      None => Ok(CollectionSchema {
        name: collection.to_string(),
        fields: HashMap::new(),
        indexes: vec![],
        options: CollectionOptions::default(),
      }),
    }
  }
  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let count = r.get(collection).map(|v| v.len()).unwrap_or(0);
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count: count as u64,
      size_bytes: 0,
      storage_size_bytes: 0,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: 0,
    })
  }
  async fn get_database_name(&self) -> OrmResult<String> {
    Ok(self.base_dir.to_string_lossy().to_string())
  }
  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Ok(Vec::new())
  }
}
