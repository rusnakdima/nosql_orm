use super::provider::ClickHouseProvider;
// ClickHouse provider on the official `clickhouse` HTTP crate.
//
// ClickHouse speaks SQL over HTTP without prepared statements, so the crate
// binds `?` placeholders client-side and every statement here goes through
// `Query::bind`. Rows come back as one `JSON` document (meta + data), which
// is parsed into the JSON objects the shared `Storage` body expects.
//
// ClickHouse is not a row store with transactions: UPDATE is a mutation,
// indexes are skip indexes, and there is no interactive transaction. The
// translations below say so in code instead of pretending otherwise.

use crate::error::OrmResult;
use crate::provider::{
  CollectionMeta, CollectionSchema, CollectionStats, FieldInfo, IndexInfo, SchemaIntrospection,
  Storage,
};
use crate::providers::sql::utils::value_as_u64;
use crate::providers::sql::SqlExecutor;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;

#[async_trait]
impl SchemaIntrospection for ClickHouseProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let sql = "SELECT name FROM system.tables WHERE database = currentDatabase() AND is_temporary = false ORDER BY name";
    let (_names, rows) = self.query_rows(sql, Vec::new()).await?;

    let mut collections = Vec::new();
    for row in rows {
      let name = row
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
      if name.is_empty() {
        continue;
      }
      let count = self.count(&name, None).await.unwrap_or(0);
      collections.push(CollectionMeta {
        name,
        document_count: count,
        size_bytes: 0,
        created_at: None,
        updated_at: None,
      });
    }
    Ok(collections)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let sql = "SELECT name, type, default_kind, default_expression FROM system.columns WHERE database = currentDatabase() AND table = ? ORDER BY position";
    let (_names, rows) = self
      .query_rows(sql, vec![Value::String(collection.to_string())])
      .await?;

    let mut fields = HashMap::new();
    for row in rows {
      let name = row
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
      if name.is_empty() {
        continue;
      }
      let field_type = row
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("String")
        .to_string();
      let nullable = field_type.contains("Nullable");
      let default_value = row
        .get("default_expression")
        .cloned()
        .filter(|value| !value.is_null());
      fields.insert(
        name.clone(),
        FieldInfo {
          name,
          field_type,
          nullable,
          default_value,
        },
      );
    }
    Ok(CollectionSchema {
      name: collection.to_string(),
      fields,
      indexes: vec![],
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    let count = self.count(collection, None).await?;
    // Part sizes live in `system.parts`; a table with no active parts (or a
    // permission error) must not fail the stats call.
    let sql = "SELECT sum(bytes_on_disk) AS size FROM system.parts WHERE database = currentDatabase() AND table = ? AND active";
    let size = self
      .query_rows(sql, vec![Value::String(collection.to_string())])
      .await
      .ok()
      .and_then(|(_names, rows)| rows.first().cloned())
      .and_then(|row| {
        row
          .get("size")
          .cloned()
          .or_else(|| row.as_object().and_then(|map| map.values().next()).cloned())
      })
      .as_ref()
      .and_then(value_as_u64)
      .unwrap_or(0);

    Ok(CollectionStats {
      name: collection.to_string(),
      document_count: count,
      size_bytes: size,
      storage_size_bytes: size,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: if count > 0 { size / count } else { 0 },
    })
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    self.list_indexes_for(collection).await
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    let (_names, rows) = self
      .query_rows("SELECT currentDatabase()", Vec::new())
      .await?;
    Ok(
      rows
        .first()
        .and_then(|row| {
          row
            .get("currentDatabase")
            .or_else(|| row.as_object().and_then(|map| map.values().next()))
        })
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_string(),
    )
  }

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    let sql = "SELECT name FROM system.databases WHERE name NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA') ORDER BY name";
    let (_names, rows) = self.query_rows(sql, Vec::new()).await?;
    Ok(
      rows
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect(),
    )
  }
}
