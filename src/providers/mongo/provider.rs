mod scoped;
use crate::error::{map_err_connection, OrmError, OrmResult};
use crate::nosql_index::{NosqlIndex, NosqlIndexInfo};
use crate::provider::{
  AdminCommands, Capability, CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth,
  FieldInfo, IndexInfo, ProviderCapabilities, ProviderConfig, RawResult, SchemaIntrospection,
  Storage, TransactionControl, TransactionId,
};
use crate::query::Filter;
use crate::structure::{
  blocking_violations, validate_records, StructureManifest, StructureViolationCode,
};
use crate::utils::generate_id;
use async_trait::async_trait;
use mongodb::{
  bson::{doc, Bson, Document},
  options::FindOptions,
  Database,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::providers::mongo::convert::{bson_to_json, json_to_bson};
use crate::providers::mongo::filter::filter_to_doc;
use crate::providers::mongo::indexes::{build_index_keys, build_index_options};

#[derive(Clone)]
pub struct MongoProvider {
  client: mongodb::Client,
  db: Database,
  admin: Database,
  // Optional 3NF contract; collections absent from it behave as before.
  structure_manifest: Arc<RwLock<Option<StructureManifest>>>,
}

impl MongoProvider {
  pub async fn connect(uri: impl AsRef<str>, db_name: impl AsRef<str>) -> OrmResult<Self> {
    // On a platform whose resolver configuration the driver cannot read
    // (Android), an SRV address is expanded here first; everywhere else
    // this is exactly `ClientOptions::parse`.
    let options = super::dns::parse_client_options(uri.as_ref()).await?;
    let client = map_err_connection(mongodb::Client::with_options(options))?;

    Ok(Self {
      db: client.database(db_name.as_ref()),
      admin: client.database("admin"),
      client,
      structure_manifest: Arc::new(RwLock::new(None)),
    })
  }

  pub async fn from_config(config: &ProviderConfig) -> OrmResult<Self> {
    let db_name = config.database.as_deref().unwrap_or("nosql_orm");
    Self::connect(&config.connection, db_name).await
  }

  pub async fn create_mongo_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    let keys = build_index_keys(index);
    let opts = build_index_options(index)?;
    let model = mongodb::IndexModel::builder()
      .keys(keys)
      .options(opts)
      .build();
    let coll = self.db.collection::<Document>(collection);
    coll.create_index(model, None).await?;
    Ok(())
  }

  pub async fn drop_mongo_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    let coll = self.db.collection::<Document>(collection);
    coll.drop_index(index_name, None).await?;
    Ok(())
  }

  async fn list_mongo_indexes(&self, collection: &str) -> OrmResult<Vec<NosqlIndexInfo>> {
    use futures_util::TryStreamExt;
    let coll = self.db.collection::<Document>(collection);
    let mut cursor = coll.list_indexes(None).await?;
    let mut indexes = Vec::new();
    while let Some(idx) = cursor.try_next().await? {
      let name = idx
        .options
        .as_ref()
        .and_then(|o| o.name.clone())
        .unwrap_or_default();
      let namespace = format!("{}.{}", self.db.name(), collection);
      let mut fields = Vec::new();
      for (k, v) in &idx.keys {
        let order = match v {
          Bson::Int32(i) => *i,
          Bson::Int64(i) => *i as i32,
          Bson::String(s) if s == "text" => 1i32,
          _ => 1i32,
        };
        fields.push((k.to_string(), order));
      }
      let opts = idx.options.as_ref();
      let unique = opts.and_then(|o| o.unique).unwrap_or(false);
      let sparse = opts.and_then(|o| o.sparse).unwrap_or(false);
      let version = opts
        .and_then(|o| o.version.clone())
        .map(|v| format!("{:?}", v));
      let expire_secs = opts
        .and_then(|o| o.expire_after.as_ref())
        .map(|d| d.as_secs() as u32);
      let index_type = if opts.and_then(|o| o.text_index_version.clone()).is_some() {
        "text"
      } else if fields.len() > 1 {
        "compound"
      } else {
        "single"
      };
      indexes.push(NosqlIndexInfo {
        name,
        namespace,
        unique,
        sparse,
        ttl_seconds: expire_secs,
        version,
        index_type: index_type.to_string(),
        fields,
      });
    }
    Ok(indexes)
  }

  fn json_to_bson(value: Value) -> OrmResult<Document> {
    json_to_bson(value)
  }

  fn bson_to_json(doc: Document) -> OrmResult<Value> {
    bson_to_json(doc)
  }

  fn filter_to_doc(filter: &Filter) -> OrmResult<Document> {
    filter_to_doc(filter)
  }

  // ─────────────────────────────────────────────────────────────────────
  // Structure-manifest enforcement (opt-in, backward compatible)
  // ─────────────────────────────────────────────────────────────────────

  pub async fn with_structure_manifest(self, manifest: StructureManifest) -> Self {
    self.set_structure_manifest(manifest).await;
    self
  }

  pub async fn set_structure_manifest(&self, manifest: StructureManifest) {
    *self.structure_manifest.write().await = Some(manifest);
  }

  pub async fn structure_manifest(&self) -> Option<StructureManifest> {
    self.structure_manifest.read().await.clone()
  }

  // Declare manifest indexes (including unique constraints and PKs) in
  // MongoDB. Mongo enforces the unique bit itself on subsequent writes.
  pub async fn apply_structure_indexes(&self) -> OrmResult<usize> {
    let Some(manifest) = self.structure_manifest().await else {
      return Ok(0);
    };
    let mut created = 0;
    for (collection, index) in manifest.index_declarations() {
      self.create_mongo_index(&collection, &index).await?;
      created += 1;
    }
    Ok(created)
  }

  // Check a prospective document using the same core as the JSON provider
  // and the engine validator. FK/derived checks need a full snapshot and are
  // deliberately fail-open here — Mongo's own unique indexes cover they
  // cannot be checked with a single-document snapshot.
  async fn validate_manifest_write(&self, collection: &str, doc: &Value) -> OrmResult<()> {
    let Some(manifest) = self.structure_manifest().await else {
      return Ok(());
    };
    if manifest.collection(collection).is_none() {
      return Ok(());
    }
    let mut snapshot: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    snapshot.insert(collection.to_string(), vec![doc.clone()]);
    let findings = validate_records(&manifest, &snapshot);
    let id = doc
      .get("id")
      .and_then(Value::as_str)
      .unwrap_or("<new>")
      .to_string();
    Self::manifest_write_check(&manifest, collection, &id, &findings)?;

    // Uniqueness against existing documents: the same field sets the JSON
    // provider checks. This closes the gap when apply_structure_indexes has
    // not been called yet, and makes duplicate writes fail consistently.
    for fields in manifest.unique_field_sets(collection) {
      let terms: Vec<Filter> = fields
        .iter()
        .filter_map(|field| {
          doc
            .get(field)
            .filter(|value| !value.is_null())
            .map(|value| Filter::Eq(field.clone(), value.clone()))
        })
        .collect();
      if terms.len() != fields.len() {
        continue; // incomplete key: the core validator reports missing required
      }
      let filter = if let Some(single) = terms.first() {
        if terms.len() == 1 {
          single.clone()
        } else {
          Filter::And(terms)
        }
      } else {
        continue;
      };
      let existing =
        Storage::find_many(self, collection, Some(&filter), None, Some(1), None, true).await?;
      if !existing.is_empty() {
        return Err(OrmError::Duplicate(format!(
          "{}: value {} already exists on unique constraint [{}]",
          collection,
          fields
            .iter()
            .filter_map(|f| doc.get(f).and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("|"),
          fields.join(", ")
        )));
      }
    }
    Ok(())
  }

  fn manifest_write_check(
    _manifest: &StructureManifest,
    collection: &str,
    id: &str,
    findings: &[crate::structure::StructureViolation],
  ) -> OrmResult<()> {
    let mine: Vec<_> = blocking_violations(findings)
      .into_iter()
      .filter(|v| v.collection == collection && v.record == id)
      .collect();
    if mine.is_empty() {
      return Ok(());
    }
    let duplicate = mine.iter().any(|v| {
      matches!(
        v.code,
        StructureViolationCode::DuplicatePrimaryKey | StructureViolationCode::UniqueViolation
      )
    });
    let message = format!("{}: {}", collection, mine[0].message);
    if duplicate {
      Err(OrmError::Duplicate(message))
    } else {
      Err(OrmError::Validation(message))
    }
  }

  fn map_insert_error(err: mongodb::error::Error) -> OrmError {
    let text = err.to_string();
    if text.contains("E11000") || text.contains("duplicate key") {
      OrmError::Duplicate(text)
    } else {
      OrmError::Mongo(err)
    }
  }
}

#[async_trait]
impl Storage for MongoProvider {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    if doc
      .get("id")
      .and_then(|v| v.as_str())
      .is_none_or(|s| s.is_empty())
    {
      doc["id"] = serde_json::json!(generate_id());
    }
    self.validate_manifest_write(collection, &doc).await?;
    let coll = self.db.collection::<Document>(collection);
    let mut bson_doc = Self::json_to_bson(doc.clone())?;
    if let Some(id) = bson_doc.remove("id") {
      bson_doc.insert("_id", id);
    }
    coll
      .insert_one(bson_doc, None)
      .await
      .map_err(Self::map_insert_error)?;
    Ok(doc)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    let coll = self.db.collection::<Document>(collection);
    let found = coll.find_one(doc! { "_id": id }, None).await?;
    found.map(Self::bson_to_json).transpose()
  }

  async fn find_many(
    &self,
    collection: &str,
    filter: Option<&Filter>,
    skip: Option<u64>,
    limit: Option<u64>,
    sort_by: Option<&str>,
    sort_asc: bool,
  ) -> OrmResult<Vec<Value>> {
    use futures_util::TryStreamExt;
    let query = filter
      .map(Self::filter_to_doc)
      .transpose()?
      .unwrap_or_else(Document::new);
    let mut opts = FindOptions::default();
    opts.skip = skip;
    opts.limit = limit.map(|n| n as i64);
    if let Some(field) = sort_by {
      opts.sort = Some(doc! { field: if sort_asc { 1i32 } else { -1i32 } });
    }
    let coll = self.db.collection::<Document>(collection);
    let mut cursor = coll.find(query, opts).await?;
    let mut results = vec![];
    while let Some(doc) = cursor.try_next().await? {
      results.push(Self::bson_to_json(doc)?);
    }
    Ok(results)
  }

  async fn update(&self, collection: &str, id: &str, doc: Value) -> OrmResult<Value> {
    let coll = self.db.collection::<Document>(collection);
    let mut bson_doc = Self::json_to_bson(doc.clone())?;
    bson_doc.remove("id");
    bson_doc.remove("_id");
    coll.replace_one(doc! { "_id": id }, bson_doc, None).await?;
    Ok(doc)
  }

  async fn update_if_unchanged(
    &self,
    collection: &str,
    id: &str,
    expected: &Value,
    doc: Value,
  ) -> OrmResult<Value> {
    let coll = self.db.collection::<Document>(collection);
    let stale = || OrmError::Provider("Conditional update refused: row changed".into());
    let prior = coll
      .find_one(doc! { "_id": id }, None)
      .await?
      .ok_or_else(stale)?;
    if &Self::bson_to_json(prior.clone())? != expected {
      return Err(stale());
    }
    if doc.get("id").is_some_and(|v| v != id) || doc.get("_id").is_some_and(|v| v != id) {
      return Err(OrmError::InvalidInput("Cannot change row identity".into()));
    }
    self.validate_manifest_write(collection, &doc).await?;
    let mut replacement = Self::json_to_bson(doc.clone())?;
    replacement.remove("id");
    replacement.remove("_id");
    // Match the server's original BSON field order, including nested objects.
    // Treat stored workflow expressions as values, never as query operators.
    let query = doc! {
      "_id": id,
      "$expr": { "$eq": ["$$ROOT", { "$literal": prior }] }
    };
    if coll
      .replace_one(query, replacement, None)
      .await?
      .matched_count
      != 1
    {
      return Err(stale());
    }
    Ok(doc)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    let coll = self.db.collection::<Document>(collection);
    // The shared patch rule: `$inc` increments, every other key is set.
    let Value::Object(fields) = patch else {
      return Err(OrmError::InvalidInput(
        "patch must be a JSON object".to_string(),
      ));
    };
    let mut set_doc = Document::new();
    let mut inc_doc = Document::new();
    for (key, value) in fields {
      if key == "$inc" {
        let Value::Object(increments) = value else {
          return Err(OrmError::InvalidInput(
            "$inc must be a JSON object".to_string(),
          ));
        };
        for (field, delta) in increments {
          inc_doc.insert(field, Self::json_to_bson(delta)?);
        }
      } else {
        set_doc.insert(key, Self::json_to_bson(value)?);
      }
    }
    let mut update = Document::new();
    if !set_doc.is_empty() {
      update.insert("$set", set_doc);
    }
    if !inc_doc.is_empty() {
      update.insert("$inc", inc_doc);
    }
    if update.is_empty() {
      return Err(OrmError::InvalidInput("patch has no fields".to_string()));
    }
    coll.update_one(doc! { "_id": id }, update, None).await?;
    self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    let coll = self.db.collection::<Document>(collection);
    let res = coll.delete_one(doc! { "_id": id }, None).await?;
    Ok(res.deleted_count > 0)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    let query = filter
      .map(Self::filter_to_doc)
      .transpose()?
      .unwrap_or_else(Document::new);
    let coll = self.db.collection::<Document>(collection);
    coll.count_documents(query, None).await.map_err(Into::into)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    let coll = self.db.collection::<Document>(collection);
    let query = filter
      .as_ref()
      .map(Self::filter_to_doc)
      .transpose()?
      .unwrap_or_else(Document::new);
    let update_doc = Self::json_to_bson(updates)?;
    let result = coll
      .update_many(query, doc! { "$set": update_doc }, None)
      .await?;
    Ok(result.modified_count as usize)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    let coll = self.db.collection::<Document>(collection);
    let query = filter
      .as_ref()
      .map(Self::filter_to_doc)
      .transpose()?
      .unwrap_or_else(Document::new);
    let result = coll.delete_many(query, None).await?;
    Ok(result.deleted_count as usize)
  }

  async fn create_index(&self, collection: &str, index: &NosqlIndex) -> OrmResult<()> {
    self.create_mongo_index(collection, index).await
  }

  async fn drop_index(&self, collection: &str, index_name: &str) -> OrmResult<()> {
    self.drop_mongo_index(collection, index_name).await
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let indexes = self.list_mongo_indexes(collection).await?;
    Ok(
      indexes
        .into_iter()
        .map(|idx| IndexInfo {
          name: idx.name,
          collection: idx.namespace,
          fields: idx.fields.into_iter().map(|(f, _)| f).collect(),
          index_type: idx.index_type,
          unique: idx.unique,
          sparse: idx.sparse,
        })
        .collect(),
    )
  }

  async fn health_check(&self) -> OrmResult<bool> {
    self
      .db
      .run_command(doc! { "ping": 1 }, None)
      .await
      .map(|_| true)
      .map_err(Into::into)
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
      .with(Capability::Indexes)
      .with(Capability::Aggregation)
  }

  async fn insert_many(&self, collection: &str, docs: Vec<Value>) -> OrmResult<usize> {
    let coll = self.db.collection::<Document>(collection);
    let mut bson_docs = Vec::new();
    for mut doc in docs {
      if doc
        .get("id")
        .and_then(|v| v.as_str())
        .is_none_or(|s| s.is_empty())
      {
        doc["id"] = serde_json::json!(generate_id());
      }
      let mut bson_doc = Self::json_to_bson(doc)?;
      if let Some(id) = bson_doc.remove("id") {
        bson_doc.insert("_id", id);
      }
      bson_docs.push(bson_doc);
    }
    let count = bson_docs.len();
    if !bson_docs.is_empty() {
      coll.insert_many(bson_docs, None).await?;
    }
    Ok(count)
  }

  async fn open_change_feed(
    &self,
    collection: &str,
  ) -> OrmResult<Option<crate::events::watch::ChangeFeed>> {
    crate::providers::mongo::watch::open_change_feed(&self.db, collection).await
  }
}

#[async_trait]
impl SchemaIntrospection for MongoProvider {
  async fn list_collections(&self) -> OrmResult<Vec<CollectionMeta>> {
    let names = self.db.list_collection_names(None).await?;
    let mut collections = Vec::new();
    for name in names {
      let coll = self.db.collection::<Document>(&name);
      let count = coll.count_documents(doc! {}, None).await?;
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

  async fn list_databases(&self) -> OrmResult<Vec<String>> {
    let result = self
      .admin
      .run_command(
        doc! { "listDatabases": 1, "nameOnly": true, "authorizedDatabases": true },
        None,
      )
      .await?;
    let mut names = Vec::new();
    if let Some(databases) = result.get("databases").and_then(|v: &Bson| v.as_array()) {
      for db_info in databases {
        if let Bson::Document(doc) = db_info {
          if let Some(name) = doc.get("name").and_then(|v| v.as_str()) {
            names.push(name.to_string());
          }
        }
      }
    }
    Ok(names)
  }

  async fn describe_collection(&self, collection: &str) -> OrmResult<CollectionSchema> {
    let coll = self.db.collection::<Document>(collection);
    let sample = coll.find_one(doc! {}, None).await?;
    let mut fields = HashMap::new();
    if let Some(doc) = sample {
      for (k, v) in doc {
        let field_type = match v {
          Bson::Null => "null".to_string(),
          Bson::Boolean(_) => "boolean".to_string(),
          Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => "number".to_string(),
          Bson::String(_) => "string".to_string(),
          Bson::Array(_) => "array".to_string(),
          Bson::Document(_) => "object".to_string(),
          Bson::Binary(_) => "binary".to_string(),
          Bson::ObjectId(_) => "objectid".to_string(),
          Bson::DateTime(_) => "datetime".to_string(),
          Bson::Timestamp(_) => "timestamp".to_string(),
          Bson::Decimal128(_) => "decimal128".to_string(),
          Bson::JavaScriptCode(_) | Bson::JavaScriptCodeWithScope(_) => "javascript".to_string(),
          _ => "unknown".to_string(),
        };
        fields.insert(
          k.clone(),
          FieldInfo {
            name: k,
            field_type,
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
      options: Default::default(),
    })
  }

  async fn get_collection_stats(&self, collection: &str) -> OrmResult<CollectionStats> {
    let coll = self.db.collection::<Document>(collection);
    let count = coll.count_documents(doc! {}, None).await?;
    Ok(CollectionStats {
      name: collection.to_string(),
      document_count: count,
      size_bytes: 0,
      storage_size_bytes: 0,
      index_count: 0,
      index_size_bytes: 0,
      average_document_size: 0,
    })
  }

  async fn list_indexes(&self, collection: &str) -> OrmResult<Vec<IndexInfo>> {
    let indexes = self.list_mongo_indexes(collection).await?;
    Ok(
      indexes
        .into_iter()
        .map(|idx| IndexInfo {
          name: idx.name,
          collection: idx.namespace,
          fields: idx.fields.into_iter().map(|(f, _)| f).collect(),
          index_type: idx.index_type,
          unique: idx.unique,
          sparse: idx.sparse,
        })
        .collect(),
    )
  }

  async fn get_database_name(&self) -> OrmResult<String> {
    Ok(self.db.name().to_string())
  }
}

#[async_trait]
impl AdminCommands for MongoProvider {
  async fn execute_raw(&self, _query: &str, _params: Vec<Value>) -> OrmResult<RawResult> {
    Err(OrmError::NotSupported(
      "Raw execution not supported for MongoDB provider".to_string(),
    ))
  }

  async fn create_collection(
    &self,
    collection: &str,
    _schema: Option<CollectionSchema>,
  ) -> OrmResult<()> {
    self.db.create_collection(collection, None).await?;
    Ok(())
  }

  async fn drop_collection(&self, collection: &str) -> OrmResult<()> {
    self
      .db
      .collection::<Document>(collection)
      .drop(None)
      .await?;
    Ok(())
  }

  async fn rename_collection(&self, from: &str, to: &str) -> OrmResult<()> {
    self
      .db
      .run_command(doc! { "renameCollection": from, "to": to }, None)
      .await?;
    Ok(())
  }

  async fn get_server_version(&self) -> OrmResult<String> {
    let build_info = self.db.run_command(doc! { "buildInfo": 1 }, None).await?;
    Ok(
      build_info
        .get_str("version")
        .unwrap_or("unknown")
        .to_string(),
    )
  }

  async fn health_check_detailed(&self) -> OrmResult<ConnectionHealth> {
    let healthy = self.health_check().await?;
    let server_version = self.get_server_version().await?;
    Ok(ConnectionHealth {
      healthy,
      latency_ms: None,
      server_version: Some(server_version),
      connected_at: None,
      pool_stats: None,
    })
  }
}

// MongoDB transactions need a session passed to every operation. The provider
// holds a Database, not a session, so it reports NotSupported instead of
// pretending a flag is a transaction.
#[async_trait]
impl TransactionControl for MongoProvider {
  async fn begin_transaction(&self) -> OrmResult<TransactionId> {
    Err(OrmError::NotSupported(
      "the MongoDB provider cannot open a transaction without a session".to_string(),
    ))
  }

  async fn commit_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the MongoDB provider cannot commit a transaction".to_string(),
    ))
  }

  async fn rollback_transaction(&self, _id: TransactionId) -> OrmResult<()> {
    Err(OrmError::NotSupported(
      "the MongoDB provider cannot roll back a transaction".to_string(),
    ))
  }

  async fn is_transaction_active(&self) -> OrmResult<bool> {
    Ok(false)
  }
}

impl MongoProvider {
  /// Inspect only the connected account, without listing users or attempting writes.
  pub async fn public_schema_reader(&self) -> OrmResult<bool> {
    Ok(self.public_reader_status().await? == PublicReaderStatus::Ready)
  }

  /// Report only fixed categories, never account or resource names.
  pub async fn public_reader_status(&self) -> OrmResult<PublicReaderStatus> {
    let status = map_err_connection(
      self
        .admin
        .run_command(doc! {"connectionStatus": 1, "showPrivileges": true}, None)
        .await,
    )?;
    Ok(reader_status(&status, self.db.name()))
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicReaderStatus {
  Ready,
  Unverifiable,
  MissingRead,
  OutsideScope,
  ExcessActions,
  WriteAccess,
}

#[cfg(test)]
fn schema_reads_only(status: &Document, database: &str) -> bool {
  reader_status(status, database) == PublicReaderStatus::Ready
}

fn reader_status(status: &Document, database: &str) -> PublicReaderStatus {
  use PublicReaderStatus::*;
  let Ok(info) = status.get_document("authInfo") else {
    return Unverifiable;
  };
  let Ok(grants) = info.get_array("authenticatedUserPrivileges") else {
    return Unverifiable;
  };
  // Forge reads the seven schema collections and the shared catalogue.
  // Require all eight even when a collection is currently empty.
  let mut missing = std::collections::BTreeSet::from([
    "manifest",
    "models",
    "screens",
    "workflows",
    "shells",
    "layouts",
    "widgets",
    "content_modules",
  ]);
  let allowed = missing.clone();
  let mut outside_scope = false;
  let mut excess_actions = false;
  for grant in grants {
    let Some(grant) = grant.as_document() else {
      return Unverifiable;
    };
    let Ok(resource) = grant.get_document("resource") else {
      return Unverifiable;
    };
    let collection = resource.get_str("collection").ok();
    let scoped = resource.get_str("db").ok() == Some(database)
      && resource.len() == 2
      && collection.is_some_and(|name| allowed.contains(name));
    outside_scope |= !scoped;
    let Ok(actions) = grant.get_array("actions") else {
      return Unverifiable;
    };
    for action in actions {
      match action.as_str() {
        Some("insert" | "update" | "remove" | "dropCollection" | "dropDatabase") => {
          return WriteAccess
        }
        Some("find") => {
          if let Some(name) = collection.filter(|_| scoped) {
            missing.remove(name);
          }
        }
        Some("listIndexes" | "collStats") => {}
        Some(_) => excess_actions = true,
        None => return Unverifiable,
      }
    }
  }
  if outside_scope {
    OutsideScope
  } else if excess_actions {
    ExcessActions
  } else if !missing.is_empty() {
    MissingRead
  } else {
    Ready
  }
}

#[cfg(test)]
mod public_client_tests {
  use super::*;
  fn grants() -> Document {
    let resources = [
      "manifest",
      "models",
      "screens",
      "workflows",
      "shells",
      "layouts",
      "widgets",
      "content_modules",
    ];
    let privileges: Vec<_> = resources
      .iter()
      .map(|&name| {
        doc! {"resource":{"db":"Schemas","collection":name},"actions":["find"]}
      })
      .collect();
    doc! {"authInfo":{"authenticatedUserPrivileges":privileges}}
  }

  #[test]
  fn require_every_release_collection() {
    assert!(schema_reads_only(&grants(), "Schemas"));
    for index in 0..8 {
      let mut status = grants();
      status
        .get_document_mut("authInfo")
        .unwrap()
        .get_array_mut("authenticatedUserPrivileges")
        .unwrap()
        .remove(index);
      assert!(!schema_reads_only(&status, "Schemas"));
    }
  }

  #[test]
  fn require_scoped_schema_reads_and_reject_extra_privileges() {
    let check = |db: &str, collection: &str, action: &str| {
      let mut status = grants();
      status
        .get_document_mut("authInfo")
        .unwrap()
        .get_array_mut("authenticatedUserPrivileges")
        .unwrap()
        .push(Bson::Document(
          doc! {"resource":{"db":db,"collection":collection},"actions":[action]},
        ));
      schema_reads_only(&status, "Schemas")
    };
    assert!(!check("Schemas", "manifests", "find"));
    assert!(!check("Schemas", "content_modules", "insert"));
    assert!(check("Schemas", "models", "find"));
    assert!(!check("Schemas", "screens", "update"));
    assert!(!check("Schemas", "users", "find"));
    assert!(!check("Schemas", "", "find"));
    assert!(!check("admin", "screens", "find"));
    assert!(!schema_reads_only(&doc! {}, "Schemas"));
  }

  #[test]
  fn diagnose_without_disclosing_grants() {
    use PublicReaderStatus::*;
    let mut status = grants();
    assert_eq!(reader_status(&status, "Schemas"), Ready);
    assert_eq!(reader_status(&doc! {}, "Schemas"), Unverifiable);
    assert_eq!(reader_status(&status, "Other"), OutsideScope);
    status
      .get_document_mut("authInfo")
      .unwrap()
      .get_array_mut("authenticatedUserPrivileges")
      .unwrap()
      .pop();
    assert_eq!(reader_status(&status, "Schemas"), MissingRead);
    for (action, expected) in [
      ("createIndex", ExcessActions),
      ("remove", WriteAccess),
      ("dropDatabase", WriteAccess),
      ("update", WriteAccess),
      ("insert", WriteAccess),
    ] {
      let mut status = grants();
      status
        .get_document_mut("authInfo")
        .unwrap()
        .get_array_mut("authenticatedUserPrivileges")
        .unwrap()
        .push(Bson::Document(
          doc! {"resource":{"db":"Schemas","collection":"screens"},"actions":[action]},
        ));
      assert_eq!(reader_status(&status, "Schemas"), expected);
    }
  }
}
