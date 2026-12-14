use super::provider::JsonProvider;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;

use crate::error::OrmResult;
use crate::provider::{
  CollectionMeta, CollectionSchema, CollectionStats, FieldInfo, IndexInfo, SchemaIntrospection,
};

#[async_trait]
impl SchemaIntrospection for JsonProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let mut collections = Vec::new();

    let mut entries = tokio::fs::read_dir(self.collections_dir()).await?;
    while let Some(entry) = entries.next_entry().await? {
      let path = entry.path();
      if path.is_file() {
        if let Some(ext) = path.extension() {
          if ext == "json" {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
              let name = stem.to_string();
              let (document_count, size_bytes) = {
                let cache = self.cache.read().await;
                if let Some(docs) = cache.get(&name) {
                  let size = docs
                    .iter()
                    .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
                    .sum::<usize>() as u64;
                  (docs.len() as u64, size)
                } else if path.exists() {
                  match tokio::fs::read_to_string(&path).await {
                    Ok(content) => match serde_json::from_str::<Vec<Value>>(&content) {
                      Ok(docs) => {
                        let size = docs
                          .iter()
                          .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
                          .sum::<usize>() as u64;
                        (docs.len() as u64, size)
                      }
                      Err(_) => (0, content.len() as u64),
                    },
                    Err(_) => (0, 0),
                  }
                } else {
                  (0, 0)
                }
              };
              collections.push(CollectionMeta {
                name,
                document_count,
                size_bytes,
                created_at: None,
                updated_at: None,
              });
            }
          }
        }
      }
    }

    collections.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(collections)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    self.ensure_loaded(collection).await?;
    let cache = self.cache.read().await;
    if let Some(docs) = cache.get(collection) {
      if let Some(Value::Object(obj)) = docs.first() {
        let mut fields = HashMap::new();
        for (k, v) in obj {
          let field_type = match v {
            Value::Null => "null".to_string(),
            Value::Bool(_) => "boolean".to_string(),
            Value::Number(_) => "number".to_string(),
            Value::String(_) => "string".to_string(),
            Value::Array(_) => "array".to_string(),
            Value::Object(_) => "object".to_string(),
          };
          fields.insert(
            k.clone(),
            FieldInfo {
              name: k.clone(),
              field_type,
              nullable: true,
              default_value: None,
            },
          );
        }
        return Ok(CollectionSchema {
          name: collection.to_string(),
          fields,
          indexes: vec![],
          options: Default::default(),
        });
      }
    }
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields: HashMap::new(),
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    self.ensure_loaded(collection).await?;
    let cache = self.cache.read().await;
    let (document_count, size_bytes) = if let Some(docs) = cache.get(collection) {
      let size = docs
        .iter()
        .map(|d| serde_json::to_string(d).map(|s| s.len()).unwrap_or(0))
        .sum::<usize>() as u64;
      (docs.len() as u64, size)
    } else {
      (0, 0)
    };
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count,
      size_bytes,
      storage_size_bytes: size_bytes,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: size_bytes.checked_div(document_count).unwrap_or(0),
    })
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Ok(Vec::new())
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    Ok("json_file".to_string())
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    Ok(vec!["json_file".to_string()])
  }
}
