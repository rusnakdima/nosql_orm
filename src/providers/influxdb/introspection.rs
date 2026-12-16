use super::provider::InfluxDbProvider;
use super::response::parse_response;
use crate::error::{OrmError, OrmResult};
use crate::provider::{
  CollectionMeta, CollectionSchema, CollectionStats, FieldInfo, IndexInfo, SchemaIntrospection,
  Storage,
};
use async_trait::async_trait;
use influxdb::ReadQuery;
use serde_json::Value;
use std::collections::HashMap;

#[async_trait]
impl SchemaIntrospection for InfluxDbProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let body = self
      .client
      .query(ReadQuery::new("SHOW MEASUREMENTS"))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB SHOW failed: {}", e)))?;
    let series = parse_response(&body)?;

    let mut names = Vec::new();
    for s in &series {
      let name_idx = s.columns.iter().position(|c| c == "name").unwrap_or(0);
      for row in &s.values {
        if let Some(Value::String(name)) = row.get(name_idx) {
          names.push(name.clone());
        }
      }
    }
    names.sort();

    let mut result = Vec::with_capacity(names.len());
    for name in names {
      let document_count = self.count(&name, None).await.unwrap_or(0);
      result.push(CollectionMeta {
        name,
        document_count,
        size_bytes: 0,
        created_at: None,
        updated_at: None,
      });
    }
    Ok(result)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let documents = self.read_all(collection).await?;
    let mut fields: HashMap<String, FieldInfo> = HashMap::new();

    for doc in &documents {
      let Some(obj) = doc.as_object() else {
        continue;
      };
      for (name, value) in obj {
        let kind = crate::utils::value_kind(value);
        match fields.get_mut(name) {
          Some(info) if info.field_type != kind && info.field_type != "mixed" => {
            info.field_type = "mixed".to_string();
          }
          Some(_) => {}
          None => {
            fields.insert(
              name.clone(),
              FieldInfo {
                name: name.clone(),
                field_type: kind.to_string(),
                nullable: true,
                default_value: None,
              },
            );
          }
        }
      }
    }

    let mut fields: Vec<_> = fields.into_iter().collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields: fields.into_iter().collect(),
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    crate::utils::validate_collection_simple(collection)?;
    let document_count = self.count(collection, None).await?;
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count,
      size_bytes: 0,
      storage_size_bytes: 0,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: 0,
    })
  }

  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Err(OrmError::NotSupported(
      "InfluxDB indexes its own series; measurements take no user indexes".to_string(),
    ))
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    // `Client` keeps the database it was built with and exposes it.
    Ok(self.client.database_name().to_string())
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    let body = self
      .client
      .query(ReadQuery::new("SHOW DATABASES"))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB SHOW failed: {}", e)))?;
    let series = parse_response(&body)?;

    let mut names = Vec::new();
    for s in &series {
      let name_idx = s.columns.iter().position(|c| c == "name").unwrap_or(0);
      for row in &s.values {
        if let Some(Value::String(name)) = row.get(name_idx) {
          names.push(name.clone());
        }
      }
    }
    Ok(names)
  }
}
