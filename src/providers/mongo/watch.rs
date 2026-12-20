// MongoDB change streams: the provider-native half of `events::watch`.
//
// `MongoProvider` answers `Storage::open_change_feed` here. A deployment that
// cannot stream (standalone mongod, or a server too old for `$changeStream`)
// is not an error: the feed is absent (`Ok(None)`) and the caller polls.

use futures_util::StreamExt;
use mongodb::{
  bson::{Bson, Document},
  change_stream::event::{ChangeStreamEvent, OperationType},
  options::{ChangeStreamOptions, FullDocumentType},
  Database,
};
use serde_json::Value;

use crate::cdc::{ChangeEvent, ChangeOp};
use crate::error::{OrmError, OrmResult};
use crate::events::watch::ChangeFeed;
use crate::providers::mongo::convert::bson_to_json;

// Server error for `$changeStream` on a deployment without change streams.
const CHANGE_STREAM_UNSUPPORTED: i32 = 40573;

// Open a change stream on one collection.
//
// `full_document: UpdateLookup` makes update events carry the current
// document, so consumers (and the watch filter) can see what a document
// became instead of a bare update description.
pub(crate) async fn open_change_feed(
  db: &Database,
  collection: &str,
) -> OrmResult<Option<ChangeFeed>> {
  let options = ChangeStreamOptions::builder()
    .full_document(Some(FullDocumentType::UpdateLookup))
    .build();
  let stream = match db
    .collection::<Document>(collection)
    .watch(None, options)
    .await
  {
    Ok(stream) => stream,
    Err(error) if is_stream_unsupported(&error) => {
      tracing::debug!("change streams unavailable, falling back to polling: {error}");
      return Ok(None);
    }
    Err(error) => return Err(OrmError::Mongo(error)),
  };
  let collection = collection.to_string();
  let events = stream.filter_map(move |item| {
    let collection = collection.clone();
    async move {
      match item {
        Ok(event) => stream_event_to_change(&collection, event).transpose(),
        Err(error) => Some(Err(OrmError::Mongo(error))),
      }
    }
  });
  Ok(Some(Box::pin(events)))
}

// Whether the driver error means "this deployment has no change streams"
// rather than a real failure (auth, network, bad pipeline).
pub(crate) fn is_stream_unsupported(error: &mongodb::error::Error) -> bool {
  if let mongodb::error::ErrorKind::Command(command) = &*error.kind {
    if unsupported_change_stream(command.code, &command.message) {
      return true;
    }
  }
  unsupported_change_stream(0, &error.to_string())
}

// The deployment-level answer, split from the driver error so it is testable:
// code 40573 is `$changeStream` on a non-replica-set server; older servers
// answer with an unrecognized-stage message instead.
pub(crate) fn unsupported_change_stream(code: i32, message: &str) -> bool {
  if code == CHANGE_STREAM_UNSUPPORTED {
    return true;
  }
  let message = message.to_ascii_lowercase();
  message.contains("$changestream")
    && (message.contains("only supported on replica sets")
      || message.contains("not supported")
      || message.contains("unrecognized"))
}

pub(super) fn stream_event_to_change(
  collection: &str,
  event: ChangeStreamEvent<Document>,
) -> OrmResult<Option<ChangeEvent>> {
  let op = match event.operation_type {
    OperationType::Insert => ChangeOp::Insert,
    OperationType::Update | OperationType::Replace => ChangeOp::Update,
    OperationType::Delete => ChangeOp::Delete,
    _ => return Ok(None),
  };
  let id = match &event.document_key {
    Some(key) => document_key_id(key)?,
    None => String::new(),
  };
  let after = match op {
    ChangeOp::Delete => None,
    _ => event.full_document.map(bson_to_json).transpose()?,
  };
  let before = event
    .full_document_before_change
    .map(bson_to_json)
    .transpose()?;
  Ok(Some(ChangeEvent {
    op,
    collection: collection.to_string(),
    id,
    before,
    after,
    timestamp: chrono::Utc::now(),
  }))
}

fn document_key_id(key: &Document) -> OrmResult<String> {
  let json = bson_to_json(key.clone())?;
  match json.get("id").or_else(|| json.get("_id")) {
    Some(Value::String(id)) => Ok(id.clone()),
    Some(other) => Ok(other.to_string()),
    None => match key.get("_id") {
      // A non-JSON id shape still names the document.
      Some(Bson::ObjectId(id)) => Ok(id.to_hex()),
      Some(other) => Ok(format!("{other:?}")),
      None => Ok(String::new()),
    },
  }
}
