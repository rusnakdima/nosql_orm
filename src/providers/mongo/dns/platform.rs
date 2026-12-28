// Where the resolver configuration comes from on this platform.
//
// The MongoDB driver builds its own DNS resolver from `/etc/resolv.conf`
// (`tokio_from_system_conf`). Android has no such file, so a `mongodb+srv`
// address cannot be resolved there. This module decides whether the
// driver's resolver is usable and, when it is not, discovers the DNS
// servers the platform itself uses.
//
// Only server addresses pass through here; the connection string never
// does, so nothing logged or returned can leak it.

use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

// The file the driver's resolver reads its configuration from.
const RESOLV_CONF: &str = "/etc/resolv.conf";

// What the platform offers for DNS resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolverSource {
  // The system resolver configuration is readable: the driver resolves
  // `mongodb+srv` exactly as before.
  System,
  // No system configuration: query these servers ourselves. Empty means the
  // platform exposes no DNS server at all; the caller then falls back to the
  // driver's public resolver preset.
  Platform(Vec<IpAddr>),
}

// Pick the resolver source: the system configuration when it exists,
// otherwise the platform's own DNS servers.
pub(crate) fn resolver_source() -> ResolverSource {
  if system_resolver_available(Path::new(RESOLV_CONF)) {
    ResolverSource::System
  } else {
    ResolverSource::Platform(platform_dns_servers())
  }
}

// Whether the driver's resolver has a configuration to read.
pub(crate) fn system_resolver_available(conf: &Path) -> bool {
  conf.exists()
}

// The DNS servers the platform uses, in preference order.
//
// Android keeps its resolver configuration in netd, not in a file. The
// addresses are published as system properties (the legacy `net.dns<N>`
// and per-interface `vendor.net.<iface>.dns<N>` / `dhcp.<iface>.dns<N>`
// names); `getprop` is how an app process reads them, and SELinux decides
// which ones it may read (on Android 15 the canonical `net.dns1` is
// restricted while `dhcp.*` and `net.<iface>.dns*` are readable). No DNS
// server is a valid answer here - the caller decides what to do without one.
fn platform_dns_servers() -> Vec<IpAddr> {
  #[cfg(target_os = "android")]
  if let Ok(link) = std::env::var("NOSQL_ORM_ANDROID_DNS") {
    let servers = link_dns_servers(&link);
    if !servers.is_empty() {
      return servers;
    }
  }
  let output = match Command::new("getprop").output() {
    Ok(output) if output.status.success() => output,
    _ => return Vec::new(),
  };
  let servers = dns_servers_from_properties(&String::from_utf8_lossy(&output.stdout));
  // Which property classes are readable is decided by SELinux, so the count
  // is worth one debug line when a resolution later fails. No addresses.
  tracing::debug!(
    "[nosql_orm] mongo: {} DNS server(s) discovered from platform properties",
    servers.len()
  );
  servers
}

#[cfg(any(target_os = "android", test))]
pub(super) fn link_dns_servers(link: &str) -> Vec<IpAddr> {
  let mut servers = Vec::new();
  for address in link.split(',').filter_map(|s| s.parse::<IpAddr>().ok()) {
    if !address.is_unspecified() && !servers.contains(&address) {
      servers.push(address);
    }
  }
  servers
}

// Extract DNS servers from `getprop` output (`[key]: [value]` lines).
//
// A property is a DNS server when its last dotted segment is `dns<number>`
// (`net.dns1`, `vendor.net.wlan0.dns1`, `dhcp.eth0.dns1`) and its value is
// an IP address. Servers are ordered by that number, then by key, and
// duplicates collapse, so one address listed under several names is queried
// once.
pub(super) fn dns_servers_from_properties(text: &str) -> Vec<IpAddr> {
  let mut found: Vec<(u32, &str, IpAddr)> = Vec::new();
  for line in text.lines() {
    let Some((key, value)) = parse_property(line) else {
      continue;
    };
    let Some(number) = dns_property_number(key) else {
      continue;
    };
    let Ok(address) = value.trim().parse::<IpAddr>() else {
      continue;
    };
    found.push((number, key, address));
  }
  found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
  let mut servers: Vec<IpAddr> = Vec::new();
  for (_, _, address) in found {
    if !servers.contains(&address) {
      servers.push(address);
    }
  }
  servers
}

// One `[key]: [value]` line of `getprop` output.
fn parse_property(line: &str) -> Option<(&str, &str)> {
  let rest = line.trim().strip_prefix('[')?;
  let (key, rest) = rest.split_once("]: [")?;
  let value = rest.strip_suffix(']')?;
  Some((key, value))
}

// The trailing number of a `dns<N>` property name, if it is one.
fn dns_property_number(key: &str) -> Option<u32> {
  let digits = key.rsplit('.').next()?.strip_prefix("dns")?;
  if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  digits.parse().ok()
}
