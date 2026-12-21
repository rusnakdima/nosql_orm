// `mongodb+srv` URI expansion: the seeds and TXT options discovered by DNS
// are turned back into an ordinary `mongodb://` URI that the driver parses
// without any DNS of its own.
//
// The URI carries credentials, so this module never logs it and its errors
// name the rule, not the offending value.

use crate::error::{OrmError, OrmResult};

const SRV_SCHEME: &str = "mongodb+srv://";
const PLAIN_SCHEME: &str = "mongodb://";

// One SRV answer: the seed to reach and its port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SrvTarget {
  pub host: String,
  pub port: u16,
}

// The TXT options the driver understands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TxtOptions {
  pub auth_source: Option<String>,
  pub replica_set: Option<String>,
  pub load_balanced: Option<bool>,
}

// Whether `uri` uses the `mongodb+srv` scheme. The driver's own parser is
// case-sensitive, so this mirrors it instead of accepting more.
pub(crate) fn is_srv_uri(uri: &str) -> bool {
  uri.starts_with(SRV_SCHEME)
}

// The parts of an SRV URI that survive expansion.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SrvUri<'a> {
  // `user:password` exactly as written.
  userinfo: Option<&'a str>,
  // The single SRV hostname (SRV forbids a port).
  pub(super) host: &'a str,
  // Everything after the authority: `/database?options`, or `?options`.
  tail: &'a str,
}

impl<'a> SrvUri<'a> {
  pub(super) fn parse(uri: &'a str) -> OrmResult<Self> {
    if !is_srv_uri(uri) {
      return Err(rule("the URI does not use the 'mongodb+srv' scheme"));
    }
    let rest = &uri[SRV_SCHEME.len()..];
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let (userinfo, host) = match authority.rsplit_once('@') {
      Some((userinfo, host)) => (Some(userinfo), host),
      None => (None, authority),
    };
    if host.is_empty() {
      return Err(rule("a 'mongodb+srv' URI needs a hostname"));
    }
    if host.starts_with('[') {
      return Err(rule(
        "a 'mongodb+srv' URI needs a hostname, not an address literal",
      ));
    }
    if host.contains(':') {
      return Err(rule("a 'mongodb+srv' URI cannot specify a port"));
    }
    if option_value(query_of(tail), "directConnection")
      .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
      return Err(rule(
        "'directConnection=true' cannot be used with 'mongodb+srv'",
      ));
    }
    Ok(Self {
      userinfo,
      host,
      tail,
    })
  }

  // Build the ordinary URI: the resolved seeds, then the original path and
  // options, the TXT options the URI does not already set, and the TLS
  // default the SRV scheme implies (the driver enables it for SRV only).
  pub(super) fn expand(&self, targets: &[SrvTarget], txt: Option<&TxtOptions>) -> String {
    let query = query_of(self.tail);
    let mut extra: Vec<String> = Vec::new();
    if !has_option(query, "tls") && !has_option(query, "ssl") {
      extra.push("tls=true".to_string());
    }
    if let Some(txt) = txt {
      if !has_option(query, "authSource") {
        if let Some(value) = &txt.auth_source {
          extra.push(format!("authSource={}", encode_option_value(value)));
        }
      }
      if !has_option(query, "replicaSet") {
        if let Some(value) = &txt.replica_set {
          extra.push(format!("replicaSet={}", encode_option_value(value)));
        }
      }
      if !has_option(query, "loadBalanced") {
        if let Some(value) = txt.load_balanced {
          extra.push(format!("loadBalanced={value}"));
        }
      }
    }

    let mut uri = String::with_capacity(64 + self.tail.len());
    uri.push_str(PLAIN_SCHEME);
    if let Some(userinfo) = self.userinfo {
      uri.push_str(userinfo);
      uri.push('@');
    }
    for (index, target) in targets.iter().enumerate() {
      if index > 0 {
        uri.push(',');
      }
      uri.push_str(&target.host);
      uri.push(':');
      uri.push_str(&target.port.to_string());
    }
    // The driver requires a slash between the hosts and the options.
    if !self.tail.starts_with('/') {
      uri.push('/');
    }
    uri.push_str(self.tail);
    if !extra.is_empty() {
      let separator = if !self.tail.contains('?') {
        "?"
      } else if query.is_empty() {
        ""
      } else {
        "&"
      };
      uri.push_str(separator);
      uri.push_str(&extra.join("&"));
    }
    uri
  }
}

fn query_of(tail: &str) -> &str {
  tail.split_once('?').map(|(_, query)| query).unwrap_or("")
}

// The value of a query option, matched by name (the driver's names are
// case-insensitive).
fn option_value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
  query.split('&').find_map(|pair| {
    let (key, value) = pair.split_once('=')?;
    key.eq_ignore_ascii_case(name).then_some(value)
  })
}

fn has_option(query: &str, name: &str) -> bool {
  query.split('&').any(|pair| {
    let key = pair.split('=').next().unwrap_or("");
    key.eq_ignore_ascii_case(name)
  })
}

// Percent-encode a TXT option value for the URI; the driver decodes it.
fn encode_option_value(value: &str) -> String {
  use std::fmt::Write;
  let mut encoded = String::with_capacity(value.len());
  for byte in value.bytes() {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
      encoded.push(byte as char);
    } else {
      let _ = write!(encoded, "%{byte:02X}");
    }
  }
  encoded
}

fn rule(message: &str) -> OrmError {
  OrmError::Connection(format!("mongodb+srv resolution failed: {message}"))
}
