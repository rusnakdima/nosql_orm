// What forge-sync selects from a hub database: the schema collections, one
// channel, and either every app or one app.
//
// The collection allow-list is the security boundary: anything else in the
// hub database (commit history, user data, provider configuration) is never
// read, copied or written.

use crate::error::{OrmError, OrmResult};
use crate::query::Filter;
use serde_json::Value;

// The channels a Forge hub stores content in, narrowest first.
pub const CHANNELS: &[&str] = &["dev", "beta", "release"];

// The Schemas-DB collections forge-sync copies. They hold app content
// (`manifest`, `models`, `screens`, `workflows`, `shells`, `layouts`,
// `widgets`) plus the platform namespace's content-module catalogue.
// `schema_commits` is history, not schema, and stays behind.
pub const SCHEMA_COLLECTIONS: &[&str] = &[
  "manifest",
  "models",
  "screens",
  "workflows",
  "shells",
  "layouts",
  "widgets",
  "content_modules",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
  // Every app's documents in the channel.
  All,
  // One app's documents in the channel, by bundle id.
  App(String),
}

impl Selection {
  // The filter a hub collection is read with: the channel always, the app
  // when one was selected.
  pub fn filter(&self, channel: &str) -> Filter {
    let mut terms = vec![Filter::Eq(
      "channel".to_string(),
      Value::String(channel.to_string()),
    )];
    if let Self::App(app) = self {
      terms.push(Filter::Eq(
        "app_id".to_string(),
        Value::String(app.clone()),
      ));
    }
    Filter::And(terms)
  }

  pub fn label(&self) -> String {
    match self {
      Self::All => "all apps".to_string(),
      Self::App(app) => format!("app {app}"),
    }
  }
}

pub fn validate_channel(channel: &str) -> OrmResult<()> {
  if CHANNELS.contains(&channel) {
    Ok(())
  } else {
    Err(OrmError::Validation(format!(
      "unknown channel '{channel}' (expected {})",
      CHANNELS.join(", ")
    )))
  }
}
