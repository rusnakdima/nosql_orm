//! Trusted, bounded edits of JSON records in one Mongo database.
use super::*;
use mongodb::options::{ReadConcern, TransactionOptions, UpdateOptions, WriteConcern};

const GUARD: &str = "_orm_batch_guard";
type Rows = BTreeMap<String, Vec<Value>>;

fn invalid() -> OrmError {
  OrmError::Validation("Invalid scoped batch or record outside scope".into())
}

// Only explicit ID fences. Never interpret arbitrary Mongo expressions,
// empty UI filter sentinels, dotted paths or null as an ownership boundary.
fn valid_filter(filter: &Filter) -> bool {
  let field = |s: &str| {
    !s.is_empty() && s != "_id" && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
  };
  let key = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
  match filter {
    Filter::Eq(f, v) => field(f) && key(v),
    Filter::In(f, vs) => field(f) && vs.iter().all(key),
    Filter::And(fs) | Filter::Or(fs) => !fs.is_empty() && fs.iter().all(valid_filter),
    _ => false,
  }
}

fn index<'a>(rows: &'a [Value], filter: &Filter) -> OrmResult<BTreeMap<&'a str, &'a Value>> {
  let mut by_id = BTreeMap::new();
  for row in rows {
    let id = row
      .get("id")
      .and_then(Value::as_str)
      .filter(|s| !s.trim().is_empty())
      .ok_or_else(invalid)?;
    if row.get("_id").is_some() || !filter.matches(row) || by_id.insert(id, row).is_some() {
      return Err(invalid());
    }
  }
  Ok(by_id)
}

impl MongoProvider {
  /// Edit explicit string-key scopes under snapshot isolation. All writers
  /// participating in the same invariant must use this method. A common
  /// transactional fence prevents write skew even for disjoint documents
  /// (e.g. revoking membership while updating a shared record). Read-only
  /// and unchanged batches do not touch the fence. Never replay the closure
  /// automatically, including after an ambiguous commit response.
  pub async fn edit_batch_scoped<T: Send>(
    &self,
    scopes: &[(&str, Filter)],
    edit: impl FnOnce(&mut Rows) -> OrmResult<T> + Send,
  ) -> OrmResult<T> {
    let mut selectors = BTreeMap::new();
    for (name, filter) in scopes {
      if name.is_empty()
        || name.starts_with('_')
        || name.starts_with("system.")
        || !name
          .bytes()
          .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        || !valid_filter(filter)
        || selectors.insert(*name, filter_to_doc(filter)?).is_some()
      {
        return Err(invalid());
      }
    }
    // Partial snapshots cannot validate cross-collection structure rules.
    if scopes.is_empty() || self.structure_manifest.read().await.is_some() {
      return Err(invalid());
    }
    let mut session = self.client.start_session(None).await?;
    session
      .start_transaction(
        TransactionOptions::builder()
          .read_concern(ReadConcern::snapshot())
          .write_concern(
            WriteConcern::builder()
              .w(mongodb::options::Acknowledgment::Majority)
              .build(),
          )
          .build(),
      )
      .await?;
    let outcome = async {
      let mut rows = Rows::new();
      let mut budget = 10_000;
      for (name, selector) in &selectors {
        let coll = self.db.collection::<Document>(name);
        let mut cursor = coll
          .find_with_session(selector.clone(), None, &mut session)
          .await?;
        let mut records = Vec::new();
        while let Some(doc) = cursor.next(&mut session).await.transpose()? {
          if budget == 0 || doc.contains_key("id") || doc.get_str("_id").is_err() {
            return Err(invalid());
          }
          budget -= 1;
          records.push(bson_to_json(doc)?);
        }
        rows.insert(name.to_string(), records);
      }
      for (name, filter) in scopes {
        index(&rows[*name], filter)?;
      }
      let original = rows.clone();
      let result = edit(&mut rows)?;
      if !rows.keys().eq(original.keys()) || rows.values().map(Vec::len).sum::<usize>() > 10_000 {
        return Err(invalid());
      }
      let mut changed = false;
      for (name, filter) in scopes {
        let old = index(&original[*name], filter)?;
        let new = index(&rows[*name], filter)?;
        if old == new {
          continue;
        }
        if !changed {
          self
            .db
            .collection::<Document>(GUARD)
            .update_one_with_session(
              doc! {"_id":"scoped"},
              doc! {"$inc":{"revision":1_i64}},
              UpdateOptions::builder().upsert(true).build(),
              &mut session,
            )
            .await?;
          changed = true;
        }
        let coll = self.db.collection::<Document>(name);
        let selector = |id: &str| doc! {"$and":[{"_id":id},selectors[name].clone()]};
        for id in old.keys().filter(|id| !new.contains_key(**id)) {
          if coll
            .delete_one_with_session(selector(id), None, &mut session)
            .await?
            .deleted_count
            != 1
          {
            return Err(invalid());
          }
        }
        for (id, row) in new {
          if old.get(id) == Some(&row) {
            continue;
          }
          let mut doc = json_to_bson(row.clone())?;
          doc.remove("id");
          doc.insert("_id", id);
          if old.contains_key(id) {
            if coll
              .replace_one_with_session(selector(id), doc, None, &mut session)
              .await?
              .matched_count
              != 1
            {
              return Err(invalid());
            }
          } else {
            coll
              .insert_one_with_session(doc, None, &mut session)
              .await?;
          }
        }
      }
      Ok(result)
    }
    .await;
    match outcome {
      Ok(value) => {
        session.commit_transaction().await?;
        Ok(value)
      }
      Err(error) => {
        let _ = session.abort_transaction().await;
        Err(error)
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn owner() -> Filter {
    Filter::Eq("user_id".into(), json!("a"))
  }

  #[test]
  fn scoped_fences_reject_ambiguous_inputs() {
    assert!(!valid_filter(&Filter::Eq("id".into(), json!(""))));
    assert!(!valid_filter(&Filter::Eq("$where".into(), json!("x"))));
    assert!(!valid_filter(&Filter::And(vec![])));
    assert!(!valid_filter(&Filter::In(
      "id".into(),
      vec![json!({"$ne":1})]
    )));
    let row = json!({"id":"x","user_id":"a"});
    assert!(index(&[row.clone(), row], &owner()).is_err());
    assert!(index(&[json!({"id":"x","user_id":"b"})], &owner()).is_err());
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
  #[ignore = "requires isolated loopback familyQA replica set and standalone test server"]
  async fn scoped_batches_reject_standalone_rollback_and_conflicts() {
    let db = format!("scoped_{}", uuid::Uuid::new_v4().simple());
    let solo = MongoProvider::connect("mongodb://127.0.0.1:43893/?directConnection=true", &db)
      .await
      .unwrap();
    let names = [("demo::data::items", owner()), ("events", owner())];
    let items = names[0].0;
    assert!(solo
      .edit_batch_scoped(&names, |_| -> OrmResult<()> { panic!("standalone read") })
      .await
      .is_err());
    let provider = MongoProvider::connect("mongodb://127.0.0.1:43892/?replicaSet=familyQA", &db)
      .await
      .unwrap();
    provider
      .insert("events", json!({"id":"secret","user_id":"b"}))
      .await
      .unwrap();
    provider
      .edit_batch_scoped(&names, |rows| {
        assert!(rows["events"].is_empty());
        rows
          .get_mut(items)
          .unwrap()
          .push(json!({"id":"item","user_id":"a","qty":1}));
        rows
          .get_mut("events")
          .unwrap()
          .push(json!({"id":"e","user_id":"a"}));
        Ok(())
      })
      .await
      .unwrap();
    provider
      .edit_batch_scoped(&names, |_| Ok(()))
      .await
      .unwrap();
    let guard = provider.find_by_id(GUARD, "scoped").await.unwrap().unwrap();
    assert_eq!(guard["revision"], 1);
    for bad in [
      json!({"id":"e2","user_id":"b"}),
      json!({"id":"secret","user_id":"a"}),
    ] {
      assert!(provider
        .edit_batch_scoped(&names, |rows| {
          rows.get_mut(items).unwrap().clear();
          rows.get_mut("events").unwrap().push(bad);
          Ok(())
        })
        .await
        .is_err());
      assert_eq!(
        provider.find_by_id(items, "item").await.unwrap().unwrap()["qty"],
        1
      );
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let second = provider.clone();
    let worker = tokio::spawn(async move {
      second
        .edit_batch_scoped(&[("events", owner())], move |rows| {
          tx.send(()).unwrap();
          wait
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
          rows.get_mut("events").unwrap().clear();
          Ok(())
        })
        .await
    });
    rx.await.unwrap();
    provider
      .edit_batch_scoped(&names, |rows| {
        rows.get_mut(items).unwrap()[0]["qty"] = json!(2);
        Ok(())
      })
      .await
      .unwrap();
    resume.send(()).unwrap();
    assert!(worker.await.unwrap().is_err());
    assert!(provider.find_by_id("events", "e").await.unwrap().is_some());
    provider
      .edit_batch_scoped(&names, |rows| {
        rows.get_mut("events").unwrap().clear();
        Ok(())
      })
      .await
      .unwrap();
    assert!(provider.find_by_id("events", "e").await.unwrap().is_none());
    assert_eq!(
      provider
        .find_by_id("events", "secret")
        .await
        .unwrap()
        .unwrap()["user_id"],
      "b"
    );
    assert_eq!(
      provider.find_by_id(items, "item").await.unwrap().unwrap()["qty"],
      2
    );
    provider.db.drop(None).await.unwrap();
  }
}
