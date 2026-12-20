// Hub connection settings read from a KEY=VALUE env file, plus masking for
// everything that reaches a log.
//
// Only the hub keys are read. Provider configuration (`FORGE_DATA_URI` and
// friends) is deliberately ignored: forge-sync copies schemas between hubs,
// it never follows the env file's provider settings.
//
// The grammar matches the app `.env` one Forge already uses: comments,
// blank lines, an optional `export ` prefix, `KEY=VALUE`, and matching
// single or double quotes around the value.

use crate::error::{OrmError, OrmResult};
use std::path::Path;

pub const HUB_URI_KEY: &str = "FORGE_HUB_URI";
pub const HUB_DATABASE_KEY: &str = "FORGE_HUB_DATABASE";

// A hub connection: the MongoDB URI and the database that holds the schemas.
#[derive(Clone, PartialEq, Eq)]
pub struct HubEnv {
  uri: String,
  database: String,
}

// Deliberately not `Display`: the URI may carry credentials. Log
// `masked_uri()` instead.
impl std::fmt::Debug for HubEnv {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter
      .debug_struct("HubEnv")
      .field("uri", &self.masked_uri())
      .field("database", &self.database)
      .finish()
  }
}

impl HubEnv {
  pub fn new(uri: impl Into<String>, database: impl Into<String>) -> Self {
    Self {
      uri: uri.into(),
      database: database.into(),
    }
  }

  // Read an env file from disk. The content is never echoed: errors name the
  // path and the rule, not the values.
  pub fn read(path: &Path) -> OrmResult<Self> {
    let text = std::fs::read_to_string(path).map_err(|error| {
      OrmError::Io(std::io::Error::new(
        error.kind(),
        format!(
          "cannot read env file '{}': {}",
          path.display(),
          error.kind()
        ),
      ))
    })?;
    Self::parse(&text)
  }

  // Parse env-file text. `FORGE_HUB_URI` is required; the database is
  // `FORGE_HUB_DATABASE` when present, else the database in the URI path,
  // else an error (forge-sync never guesses which database to write to).
  pub fn parse(text: &str) -> OrmResult<Self> {
    let mut uri = None;
    let mut database = None;
    for (key, value) in parse_env_lines(text) {
      match key.as_str() {
        HUB_URI_KEY => uri = Some(value),
        HUB_DATABASE_KEY => database = Some(value),
        _ => {}
      }
    }
    let uri = uri
      .filter(|value| !value.trim().is_empty())
      .ok_or_else(|| OrmError::Validation(format!("env file has no {HUB_URI_KEY}")))?;
    let database = database
      .filter(|value| !value.trim().is_empty())
      .or_else(|| database_from_uri(&uri))
      .ok_or_else(|| {
        OrmError::Validation(format!(
          "env file has no {HUB_DATABASE_KEY} and {HUB_URI_KEY} names no database"
        ))
      })?;
    Ok(Self { uri, database })
  }

  pub fn uri(&self) -> &str {
    &self.uri
  }

  pub fn database(&self) -> &str {
    &self.database
  }

  // The URI with every credential replaced, safe for logs.
  pub fn masked_uri(&self) -> String {
    mask_uri(&self.uri)
  }

  // Best-effort scrub of this hub's credentials from free text: driver
  // errors may echo the connection string, so the raw URI and its password
  // are replaced before anything is printed.
  pub fn mask_text(&self, text: &str) -> String {
    let mut masked = text.replace(&self.uri, &self.masked_uri());
    if let Some(password) = uri_password(&self.uri) {
      if !password.is_empty() {
        masked = masked.replace(password.as_str(), "***");
      }
    }
    masked
  }
}

// Every KEY=VALUE assignment in env-file text, in order.
pub fn parse_env_lines(text: &str) -> Vec<(String, String)> {
  text.lines().filter_map(parse_env_line).collect()
}

fn parse_env_line(line: &str) -> Option<(String, String)> {
  let line = line.trim();
  if line.is_empty() || line.starts_with('#') {
    return None;
  }
  let line = line.strip_prefix("export ").unwrap_or(line).trim();
  let (key, value) = line.split_once('=')?;
  let key = key.trim();
  if key.is_empty() {
    return None;
  }
  Some((
    key.to_string(),
    strip_matching_quotes(value.trim()).to_string(),
  ))
}

fn strip_matching_quotes(value: &str) -> &str {
  value
    .strip_prefix('"')
    .and_then(|v| v.strip_suffix('"'))
    .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
    .unwrap_or(value)
}

// The database named in a MongoDB URI path (`mongodb://host:27018/Schemas`).
fn database_from_uri(uri: &str) -> Option<String> {
  let after_scheme = uri.split_once("://")?.1;
  let path = after_scheme.split_once('/')?.1;
  let first = path
    .split(['?', '#'])
    .next()
    .unwrap_or("")
    .split('/')
    .next()
    .unwrap_or("");
  if first.is_empty() {
    None
  } else {
    Some(first.to_string())
  }
}

// Mask the credentials of a MongoDB URI: the password in `user:password@`,
// a whole userinfo that has no `:` (a token used as the user), and the value
// of any query parameter whose name looks secret-bearing. Host, port and
// database stay readable - they are not credentials.
pub fn mask_uri(uri: &str) -> String {
  let (base, query) = match uri.split_once('?') {
    Some((base, query)) => (base, Some(query)),
    None => (uri, None),
  };
  let masked = mask_authority(base);
  match query {
    Some(query) => format!("{}?{}", masked, mask_query(query)),
    None => masked,
  }
}

fn mask_authority(uri: &str) -> String {
  let Some(scheme_end) = uri.find("://") else {
    return uri.to_string();
  };
  let (scheme, rest) = uri.split_at(scheme_end + 3);
  let (authority, tail) = match rest.find('/') {
    Some(index) => rest.split_at(index),
    None => (rest, ""),
  };
  let masked = match authority.rsplit_once('@') {
    Some((userinfo, host)) => {
      let userinfo = match userinfo.split_once(':') {
        Some((user, _password)) => format!("{user}:***"),
        None => "***".to_string(),
      };
      format!("{userinfo}@{host}")
    }
    None => authority.to_string(),
  };
  format!("{scheme}{masked}{tail}")
}

fn mask_query(query: &str) -> String {
  query
    .split('&')
    .map(|pair| match pair.split_once('=') {
      Some((key, _value)) if key_is_secret(key) => format!("{key}=***"),
      _ => pair.to_string(),
    })
    .collect::<Vec<_>>()
    .join("&")
}

fn key_is_secret(key: &str) -> bool {
  let key = key.to_ascii_lowercase();
  ["password", "secret", "token", "key", "credential"]
    .iter()
    .any(|needle| key.contains(needle))
}

// The raw password in the URI userinfo, for scrubbing free text.
fn uri_password(uri: &str) -> Option<String> {
  let after_scheme = uri.split_once("://")?.1;
  let authority = after_scheme
    .split(['/', '?', '#'])
    .next()
    .unwrap_or(after_scheme);
  let (userinfo, _host) = authority.rsplit_once('@')?;
  let (_user, password) = userinfo.split_once(':')?;
  Some(password.to_string())
}
