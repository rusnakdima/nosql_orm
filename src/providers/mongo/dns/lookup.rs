// SRV/TXT discovery over the platform's DNS servers, for platforms whose
// resolver configuration the driver cannot read (Android has no
// `/etc/resolv.conf`).
//
// The wire format lives in `message`, the URI rewrite in `expand` and the
// server discovery in `platform`; this module owns the UDP exchange and the
// record semantics. The connection string passes through untouched except
// for the final expansion, and it is never logged.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use mongodb::options::{ClientOptions, ResolverConfig};
use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::error::{map_err_connection, OrmError, OrmResult};

use super::expand::{self, SrvTarget, SrvUri, TxtOptions};
use super::message::{self, Message, RecordData, RecordType};
use super::platform::{self, ResolverSource};

// DNS over UDP: the only port a nameserver answers on.
const DNS_PORT: u16 = 53;
// Rounds over the server list before giving up.
const ATTEMPTS: usize = 2;
// One query waits this long for an answer.
const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
// The public-preset fallback may wait on unreachable nameservers; boot must
// not.
const FALLBACK_TIMEOUT: Duration = Duration::from_secs(10);

// Parse a Mongo connection string into client options.
//
// On a platform with a readable resolver configuration this is exactly
// `ClientOptions::parse` (the driver resolves `mongodb+srv` itself). When
// the system configuration is missing - Android - the SRV and TXT records
// are queried against the platform's own DNS servers and the driver gets an
// already-expanded `mongodb://` URI. With no platform DNS either, the
// driver's public resolver preset is the last resort.
pub(crate) async fn parse_client_options(uri: &str) -> OrmResult<ClientOptions> {
  if !expand::is_srv_uri(uri) {
    return map_err_connection(ClientOptions::parse(uri).await);
  }
  match platform::resolver_source() {
    ResolverSource::System => map_err_connection(ClientOptions::parse(uri).await),
    ResolverSource::Platform(servers) if servers.is_empty() => {
      tracing::debug!(
        "[nosql_orm] mongo: no platform DNS server was found; resolving with a public preset"
      );
      let parse = ClientOptions::parse_with_resolver_config(uri, ResolverConfig::cloudflare());
      match timeout(FALLBACK_TIMEOUT, parse).await {
        Ok(options) => map_err_connection(options),
        Err(_) => Err(OrmError::Connection(
          "no platform DNS server was found and the public resolver did not answer".to_string(),
        )),
      }
    }
    ResolverSource::Platform(servers) => {
      let expanded = resolve_srv_uri(uri, &servers).await?;
      map_err_connection(ClientOptions::parse(expanded).await)
    }
  }
}

// Expand an SRV URI through the given DNS servers into a plain URI. The
// result carries credentials, so callers must not log it.
async fn resolve_srv_uri(uri: &str, servers: &[IpAddr]) -> OrmResult<String> {
  let srv = SrvUri::parse(uri)?;
  let targets = lookup_srv(servers, srv.host).await?;
  let txt = lookup_txt(servers, srv.host).await?;
  // The one observable fact of a successful platform resolution: no
  // address, no hostname, just that the records were found.
  tracing::info!(
    "[nosql_orm] mongo: the platform resolver expanded an SRV address into {} seed(s)",
    targets.len()
  );
  Ok(srv.expand(&targets, txt.as_ref()))
}

async fn lookup_srv(servers: &[IpAddr], host: &str) -> OrmResult<Vec<SrvTarget>> {
  let name = format!("_mongodb._tcp.{host}");
  let message = query(servers, &name, RecordType::Srv).await?;
  srv_targets(host, &message)
}

// The seeds of one SRV answer, mirroring the driver's rules: the hostname
// needs a domain, every target must belong to it, and at least one target
// must remain.
pub(super) fn srv_targets(host: &str, message: &Message) -> OrmResult<Vec<SrvTarget>> {
  let parts: Vec<&str> = host.split('.').collect();
  if parts.len() < 3 {
    return Err(rule(
      "a 'mongodb+srv' hostname must have at least three '.'-delimited parts",
    ));
  }
  let domain = &parts[1..];
  let mut targets = Vec::new();
  for record in &message.answers {
    let RecordData::Srv { target, port, .. } = &record.data else {
      continue;
    };
    let mut target_parts: Vec<&str> = target.split('.').collect();
    // A trailing dot only marks the name as absolute.
    if target_parts.last() == Some(&"") {
      target_parts.pop();
    }
    if target_parts.len() < 2 || !target_parts[1..].ends_with(domain) {
      return Err(rule(
        "an SRV target does not belong to the requested domain",
      ));
    }
    targets.push(SrvTarget {
      host: target_parts.join("."),
      port: *port,
    });
  }
  if targets.is_empty() {
    return Err(rule("the SRV lookup returned no records"));
  }
  Ok(targets)
}

async fn lookup_txt(servers: &[IpAddr], host: &str) -> OrmResult<Option<TxtOptions>> {
  let message = query(servers, host, RecordType::Txt).await?;
  txt_options(&message)
}

// The TXT options of one answer. A domain without TXT records is not an
// error (the driver treats it as "no options"); several records are.
pub(super) fn txt_options(message: &Message) -> OrmResult<Option<TxtOptions>> {
  let mut records = message
    .answers
    .iter()
    .filter_map(|record| match &record.data {
      RecordData::Txt(parts) => Some(parts),
      _ => None,
    });
  let Some(parts) = records.next() else {
    return Ok(None);
  };
  if records.next().is_some() {
    return Err(rule("the TXT lookup returned more than one record"));
  }
  let text = parts.concat();
  parse_txt_options(&text).map(Some)
}

pub(super) fn parse_txt_options(text: &str) -> OrmResult<TxtOptions> {
  let mut options = TxtOptions::default();
  for pair in text.split('&') {
    let fields: Vec<&str> = pair.split('=').collect();
    let [key, value] = fields[..] else {
      return Err(rule("a TXT option is not a 'key=value' pair"));
    };
    match key.to_ascii_lowercase().as_str() {
      "authsource" => options.auth_source = Some(value.to_string()),
      "replicaset" => options.replica_set = Some(value.to_string()),
      "loadbalanced" => {
        options.load_balanced = Some(match value {
          "true" => true,
          "false" => false,
          _ => {
            return Err(rule(
              "a 'loadBalanced' TXT option is neither 'true' nor 'false'",
            ))
          }
        })
      }
      _ => {
        return Err(rule(
          "the TXT record carries an option 'mongodb+srv' does not allow",
        ))
      }
    }
  }
  Ok(options)
}

// Ask the servers, in order, until one answers; every server gets a second
// chance in case a UDP datagram was lost.
pub(super) async fn query(
  servers: &[IpAddr],
  name: &str,
  record_type: RecordType,
) -> OrmResult<Message> {
  let mut last_error = None;
  for _ in 0..ATTEMPTS {
    for server in servers {
      match query_once(*server, name, record_type).await {
        Ok(message) => return Ok(message),
        Err(error) => last_error = Some(error),
      }
    }
  }
  Err(last_error.unwrap_or_else(|| rule("no DNS server answered the query")))
}

async fn query_once(server: IpAddr, name: &str, record_type: RecordType) -> OrmResult<Message> {
  let bind = if server.is_ipv4() {
    SocketAddr::from(([0, 0, 0, 0], 0))
  } else {
    SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
  };
  let socket = UdpSocket::bind(bind).await?;
  socket.connect(SocketAddr::new(server, DNS_PORT)).await?;

  let id = rand::random::<u16>();
  let packet = message::encode_query(id, name, record_type)?;
  socket.send(&packet).await?;

  let mut buffer = [0u8; 4096];
  let length = timeout(QUERY_TIMEOUT, socket.recv(&mut buffer))
    .await
    .map_err(|_| OrmError::Timeout("the DNS query timed out".to_string()))??;
  let answer = message::parse_message(&buffer[..length])?;
  if answer.id != id {
    return Err(rule("the DNS answer does not match the query"));
  }
  if !answer.is_response {
    return Err(rule("the DNS packet is not a response"));
  }
  if answer.truncated {
    return Err(rule("the DNS answer was truncated"));
  }
  match answer.rcode {
    // NXDOMAIN: the name has no records, which each caller decides about.
    0 | 3 => Ok(answer),
    code => Err(rule(&format!(
      "the DNS server answered with error code {code}"
    ))),
  }
}

fn rule(message: &str) -> OrmError {
  OrmError::Connection(format!("mongodb+srv resolution failed: {message}"))
}
