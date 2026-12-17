use super::*;

#[async_trait]
impl Storage for JsonTreeProvider {
  async fn insert(&self, collection: &str, mut doc: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    // Same id-minting rule as the flat JSON provider: a missing id is
    // generated, not rejected.
    if doc
      .get("id")
      .and_then(|v| v.as_str())
      .is_none_or(|s| s.is_empty())
    {
      doc["id"] = serde_json::json!(crate::utils::generate_id());
    }
    // reject duplicate
    {
      let r = self.cache.read().await;
      if let Some(recs) = r.get(collection) {
        let id = get_document_id_string(&doc)?;
        if recs
          .iter()
          .any(|r| id_of(r).as_deref() == Some(id.as_str()))
        {
          return Err(OrmError::Duplicate(format!("id={}", id)));
        }
      }
    }
    self.store_document(collection, &doc, true)?;
    let mut w = self.cache.write().await;
    let records = w.entry(collection.to_string()).or_default();
    records.push(doc.clone());
    Ok(doc)
  }

  async fn find_by_id(&self, collection: &str, id: &str) -> OrmResult<Option<Value>> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let result = r
      .get(collection)
      .and_then(|recs| recs.iter().find(|d| id_of(d).as_deref() == Some(id)))
      .cloned();
    Ok(result)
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
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let records = match r.get(collection) {
      Some(v) => v,
      None => return Ok(vec![]),
    };
    let mut results: Vec<Value> = records
      .iter()
      .filter(|d| filter.is_none_or(|f| f.matches(d)))
      .cloned()
      .collect();
    if let Some(field) = sort_by {
      results.sort_by(|a, b| {
        let av = a.get(field);
        let bv = b.get(field);
        let ord = compare_values(av, bv);
        if sort_asc {
          ord
        } else {
          ord.reverse()
        }
      });
    }
    let skip = skip.unwrap_or(0) as usize;
    let results: Vec<Value> = results.into_iter().skip(skip).collect();
    let results = match limit {
      Some(n) => results.into_iter().take(n as usize).collect(),
      None => results,
    };
    Ok(results)
  }

  async fn update(&self, collection: &str, id: &str, mut doc: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    if let Value::Object(ref mut obj) = doc {
      obj.insert("id".to_string(), serde_json::json!(id));
    }
    // validate existence
    {
      let r = self.cache.read().await;
      let exists = r
        .get(collection)
        .map(|recs| recs.iter().any(|d| id_of(d).as_deref() == Some(id)))
        .unwrap_or(false);
      if !exists {
        return Err(OrmError::NotFound(format!("{}/{}", collection, id)));
      }
    }
    self.store_document(collection, &doc, false)?;
    let mut w = self.cache.write().await;
    let records = w
      .get_mut(collection)
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    let pos = records
      .iter()
      .position(|r| id_of(r).as_deref() == Some(id))
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    records[pos] = doc.clone();
    Ok(doc)
  }

  async fn patch(&self, collection: &str, id: &str, patch: Value) -> OrmResult<Value> {
    self.ensure_loaded(collection).await?;
    // read existing
    let existing = self
      .find_by_id(collection, id)
      .await?
      .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
    // One patch rule shared with the flat JSON provider (shallow merge + $inc).
    let merged = crate::utils::apply_patch(existing, patch);
    self.update(collection, id, merged).await
  }

  async fn delete(&self, collection: &str, id: &str) -> OrmResult<bool> {
    self.ensure_loaded(collection).await?;
    let mut cache = self.cache.write().await;
    let Some(records) = cache.get_mut(collection) else {
      return Ok(false);
    };
    if !records
      .iter()
      .any(|record| id_of(record).as_deref() == Some(id))
    {
      return Ok(false);
    }
    match std::fs::remove_file(doc_path(&self.base_dir, collection, id)?) {
      Ok(()) => {}
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
      Err(error) => return Err(error.into()),
    }
    records.retain(|record| id_of(record).as_deref() != Some(id));
    Ok(true)
  }

  async fn count(&self, collection: &str, filter: Option<&Filter>) -> OrmResult<u64> {
    self.ensure_loaded(collection).await?;
    let r = self.cache.read().await;
    let count = r
      .get(collection)
      .map(|recs| {
        recs
          .iter()
          .filter(|d| filter.is_none_or(|f| f.matches(d)))
          .count()
      })
      .unwrap_or(0);
    Ok(count as u64)
  }

  async fn update_many(
    &self,
    collection: &str,
    filter: Option<Filter>,
    updates: Value,
  ) -> OrmResult<usize> {
    self.ensure_loaded(collection).await?;
    // Collect ids to update
    let ids: Vec<String> = {
      let r = self.cache.read().await;
      r.get(collection)
        .map(|recs| {
          recs
            .iter()
            .filter(|d| filter.as_ref().is_none_or(|f| f.matches(d)))
            .filter_map(id_of)
            .collect()
        })
        .unwrap_or_default()
    };
    let mut count = 0;
    for id in ids {
      let existing = self
        .find_by_id(collection, &id)
        .await?
        .ok_or_else(|| OrmError::NotFound(format!("{}/{}", collection, id)))?;
      let mut merged = existing;
      if let (Value::Object(base), Value::Object(patch)) = (&mut merged, &updates) {
        for (k, v) in patch {
          if k != "$inc" {
            base.insert(k.clone(), v.clone());
          }
        }
      }
      self.update(collection, &id, merged).await?;
      count += 1;
    }
    Ok(count)
  }

  async fn delete_many(&self, collection: &str, filter: Option<Filter>) -> OrmResult<usize> {
    self.ensure_loaded(collection).await?;
    let ids: Vec<String> = {
      let r = self.cache.read().await;
      r.get(collection)
        .map(|recs| {
          recs
            .iter()
            // None means match-all, the same contract as every backend.
            .filter(|d| filter.as_ref().is_none_or(|f| f.matches(d)))
            .filter_map(id_of)
            .collect()
        })
        .unwrap_or_default()
    };
    let mut deleted = 0;
    for id in ids {
      if self.delete(collection, &id).await? {
        deleted += 1;
      }
    }
    Ok(deleted)
  }

  async fn create_index(&self, _collection: &str, _index: &NosqlIndex) -> OrmResult<()> {
    Ok(())
  }
  async fn drop_index(&self, _collection: &str, _index_name: &str) -> OrmResult<()> {
    Ok(())
  }
  async fn list_indexes(&self, _collection: &str) -> OrmResult<Vec<IndexInfo>> {
    Ok(Vec::new())
  }

  fn capabilities(&self) -> ProviderCapabilities {
    ProviderCapabilities::none()
  }

  async fn health_check(&self) -> OrmResult<bool> {
    Ok(true)
  }

  async fn find_all(&self, collection: &str) -> OrmResult<Vec<Value>> {
    self
      .find_many(collection, None, None, None, None, true)
      .await
  }

  async fn exists(&self, collection: &str, id: &str) -> OrmResult<bool> {
    Ok(self.find_by_id(collection, id).await?.is_some())
  }
}
