// Unit tests for SRV resolution: resolver-config selection, the DNS wire
// format on fixture packets, the SRV/TXT record semantics and the URI
// rewrite. No network is touched; the live check at the bottom only runs
// when NOSQL_ORM_DNS_SERVER names a nameserver.

use std::net::IpAddr;

use super::expand::{is_srv_uri, SrvTarget, SrvUri, TxtOptions};
use super::lookup::{parse_txt_options, query, srv_targets, txt_options};
use super::message::{encode_query, parse_message, Message, Record, RecordData, RecordType};
use super::platform::{dns_servers_from_properties, system_resolver_available};

fn ip(address: &str) -> IpAddr {
  address.parse().expect("test address")
}

#[test]
fn android_link_resolvers_preserve_order_and_allow_legacy_fallback() {
  use super::platform::link_dns_servers;
  assert_eq!(
    link_dns_servers("10.0.2.3,invalid,2001:db8::1,10.0.2.3"),
    vec![ip("10.0.2.3"), ip("2001:db8::1")]
  );
  assert!(link_dns_servers("0.0.0.0,,::,bad").is_empty());
}

// A DNS name in wire form.
fn name(labels: &[&str]) -> Vec<u8> {
  let mut bytes = Vec::new();
  for label in labels {
    bytes.push(label.len() as u8);
    bytes.extend_from_slice(label.as_bytes());
  }
  bytes.push(0);
  bytes
}

// One answer record with explicit RDATA.
fn answer(owner: &[u8], record_type: u16, ttl: u32, rdata: &[u8]) -> Vec<u8> {
  answer_with_length(owner, record_type, ttl, rdata.len() as u16, rdata)
}

// One answer record whose declared RDATA length may disagree with the bytes
// written after it.
fn answer_with_length(
  owner: &[u8],
  record_type: u16,
  ttl: u32,
  declared: u16,
  rdata: &[u8],
) -> Vec<u8> {
  let mut bytes = Vec::new();
  bytes.extend_from_slice(owner);
  bytes.extend_from_slice(&record_type.to_be_bytes());
  bytes.extend_from_slice(&1u16.to_be_bytes());
  bytes.extend_from_slice(&ttl.to_be_bytes());
  bytes.extend_from_slice(&declared.to_be_bytes());
  bytes.extend_from_slice(rdata);
  bytes
}

// A response with one question and the given answers.
fn response(id: u16, flags: u16, qname: &[u8], qtype: u16, answers: &[Vec<u8>]) -> Vec<u8> {
  let mut bytes = Vec::new();
  bytes.extend_from_slice(&id.to_be_bytes());
  bytes.extend_from_slice(&flags.to_be_bytes());
  bytes.extend_from_slice(&1u16.to_be_bytes());
  bytes.extend_from_slice(&(answers.len() as u16).to_be_bytes());
  bytes.extend_from_slice(&[0, 0, 0, 0]);
  bytes.extend_from_slice(qname);
  bytes.extend_from_slice(&qtype.to_be_bytes());
  bytes.extend_from_slice(&1u16.to_be_bytes());
  for answer in answers {
    bytes.extend_from_slice(answer);
  }
  bytes
}

// A response to `_mongodb._tcp.cluster.example.com SRV` with two seeds,
// whose owner names and targets use compression pointers (the target points
// at `example` inside the question).
fn srv_response() -> Vec<u8> {
  let qname = name(&["_mongodb", "_tcp", "cluster", "example", "com"]);
  // Offset of `example` in the question: 12 + (1+8) + (1+4) + (1+7).
  let example = 34u8;
  let owner = [0xc0, 0x0c];
  let mut first = vec![0, 0, 0, 0, 0x69, 0x89, 4];
  first.extend_from_slice(b"ac-1");
  first.extend_from_slice(&[0xc0, example]);
  let mut second = vec![0, 0, 0, 0, 0x69, 0x8a, 4];
  second.extend_from_slice(b"ac-2");
  second.extend_from_slice(&[0xc0, example]);
  response(
    0x1234,
    0x8180,
    &qname,
    33,
    &[
      answer(&owner, 33, 60, &first),
      answer(&owner, 33, 30, &second),
    ],
  )
}

// A response to `cluster.example.com TXT`; the record's text is split into
// two character-strings, as DNS allows.
fn txt_response() -> Vec<u8> {
  let qname = name(&["cluster", "example", "com"]);
  let mut rdata = vec![14];
  rdata.extend_from_slice(b"authSource=adm");
  rdata.push(17);
  rdata.extend_from_slice(b"in&replicaSet=rs0");
  response(
    0x1234,
    0x8180,
    &qname,
    16,
    &[answer(&qname, 16, 120, &rdata)],
  )
}

// One SRV answer per (target, port), as the semantic layer sees it.
fn srv_message(records: &[(&str, u16)]) -> Message {
  Message {
    id: 1,
    is_response: true,
    truncated: false,
    rcode: 0,
    answers: records
      .iter()
      .map(|(target, port)| Record {
        name: "_mongodb._tcp.cluster.example.com".to_string(),
        ttl: 60,
        data: RecordData::Srv {
          priority: 0,
          weight: 0,
          port: *port,
          target: (*target).to_string(),
        },
      })
      .collect(),
  }
}

#[test]
fn the_system_resolver_counts_only_when_its_configuration_exists() {
  let dir = tempfile::tempdir().expect("tempdir");
  let conf = dir.path().join("resolv.conf");
  assert!(!system_resolver_available(&conf));
  std::fs::write(&conf, "nameserver 127.0.0.53\n").expect("write");
  assert!(system_resolver_available(&conf));
}

#[test]
fn dns_servers_come_from_dns_properties_in_number_order() {
  // A real `getprop` shape on the Android emulator: the legacy `net.dns1`
  // is empty, the vendor per-interface alias carries the address, and
  // non-DNS `dns`-looking names (`mdnsd`, `dnsproxyd`) must be ignored.
  let properties = "\
[init.svc.mdnsd]: [running]
[net.dns2]: [8.8.4.4]
[vendor.net.wlan0.dns1]: [10.0.2.3]
[net.dns1]: [8.8.8.8]
[dhcp.eth0.dns1]: [10.0.2.3]
[net.dns3]: []
[ro.boottime.mdnsd]: [470]
[dnsproxyd]: [1]
";
  assert_eq!(
    dns_servers_from_properties(properties),
    vec![ip("10.0.2.3"), ip("8.8.8.8"), ip("8.8.4.4")]
  );
}

#[test]
fn a_query_is_the_header_and_one_question() {
  let packet = encode_query(
    0x1234,
    "_mongodb._tcp.cluster.example.com.",
    RecordType::Srv,
  )
  .expect("encode");
  assert_eq!(&packet[0..2], &[0x12, 0x34]);
  assert_eq!(&packet[2..4], &[0x01, 0x00]); // recursion desired
  assert_eq!(&packet[4..6], &[0x00, 0x01]); // one question
  assert_eq!(&packet[6..12], &[0, 0, 0, 0, 0, 0]);
  let qname = &packet[12..packet.len() - 4];
  assert_eq!(
    qname,
    b"\x08_mongodb\x04_tcp\x07cluster\x07example\x03com\x00"
  );
  assert_eq!(&packet[packet.len() - 4..], &[0x00, 0x21, 0x00, 0x01]);
}

#[test]
fn an_oversized_label_is_rejected_before_it_reaches_the_wire() {
  let name = format!("{}.example.com", "a".repeat(64));
  let error = encode_query(1, &name, RecordType::Txt).expect_err("must fail");
  assert!(error.to_string().contains("oversized label"), "{error}");
}

#[test]
fn an_srv_answer_yields_every_seed_with_its_port() {
  let message = parse_message(&srv_response()).expect("parse");
  assert_eq!(message.id, 0x1234);
  assert!(message.is_response);
  assert!(!message.truncated);
  assert_eq!(message.rcode, 0);
  assert_eq!(message.answers.len(), 2);
  assert_eq!(message.answers[0].ttl, 60);
  assert_eq!(
    srv_targets("cluster.example.com", &message).expect("targets"),
    vec![
      SrvTarget {
        host: "ac-1.example.com".to_string(),
        port: 27017,
      },
      SrvTarget {
        host: "ac-2.example.com".to_string(),
        port: 27018,
      },
    ]
  );
}

#[test]
fn a_txt_answer_joins_its_character_strings() {
  let message = parse_message(&txt_response()).expect("parse");
  assert_eq!(
    txt_options(&message).expect("options"),
    Some(TxtOptions {
      auth_source: Some("admin".to_string()),
      replica_set: Some("rs0".to_string()),
      load_balanced: None,
    })
  );
}

#[test]
fn a_missing_record_set_is_not_an_error_for_txt_but_is_for_srv() {
  let qname = name(&["cluster", "example", "com"]);
  // NXDOMAIN: the name does not exist.
  let message = parse_message(&response(0x1234, 0x8183, &qname, 16, &[])).expect("parse");
  assert_eq!(message.rcode, 3);
  assert_eq!(txt_options(&message).expect("txt"), None);
  let error = srv_targets("cluster.example.com", &message).expect_err("no srv");
  assert!(error.to_string().contains("no records"), "{error}");
}

#[test]
fn an_srv_target_outside_the_domain_names_the_rule() {
  let message = srv_message(&[("ac-1.other.com", 27017)]);
  let error = srv_targets("cluster.example.com", &message).expect_err("mismatch");
  assert!(error.to_string().contains("does not belong"), "{error}");
  assert!(!error.to_string().contains("ac-1"), "{error}");
}

#[test]
fn an_srv_hostname_needs_a_domain() {
  let message = srv_message(&[("ac-1.example.com", 27017)]);
  let error = srv_targets("example.com", &message).expect_err("two parts");
  assert!(error.to_string().contains("three"), "{error}");
}

#[test]
fn a_second_txt_record_names_the_rule() {
  let qname = name(&["cluster", "example", "com"]);
  let record = answer(&qname, 16, 60, &[3, b'a', b'=', b'b']);
  let message = parse_message(&response(
    0x1234,
    0x8180,
    &qname,
    16,
    &[record.clone(), record],
  ))
  .expect("parse");
  let error = txt_options(&message).expect_err("two records");
  assert!(error.to_string().contains("more than one"), "{error}");
}

#[test]
fn a_truncated_answer_is_an_error() {
  let packet = srv_response();
  let error = parse_message(&packet[..packet.len() - 1]).expect_err("short");
  assert!(error.to_string().contains("DNS"), "{error}");
}

#[test]
fn a_compression_pointer_loop_is_an_error() {
  let qname = name(&["cluster", "example", "com"]);
  let mut packet = response(0x1234, 0x8180, &qname, 33, &[]);
  // Patch in one answer whose owner name points at itself.
  packet[6..8].copy_from_slice(&1u16.to_be_bytes());
  let offset = packet.len();
  packet.extend_from_slice(&[0xc0, offset as u8]);
  let error = parse_message(&packet).expect_err("loop");
  assert!(error.to_string().contains("pointer loop"), "{error}");
}

#[test]
fn a_record_longer_than_its_declared_length_is_an_error() {
  let qname = name(&["cluster", "example", "com"]);
  let mut rdata = vec![0, 0, 0, 0, 0x69, 0x89];
  rdata.extend_from_slice(&name(&["com"]));
  // The record parses as an SRV body of 11 bytes but declares 5.
  let record = answer_with_length(&qname, 33, 60, 5, &rdata);
  let error =
    parse_message(&response(0x1234, 0x8180, &qname, 33, &[record])).expect_err("declared length");
  assert!(error.to_string().contains("declared length"), "{error}");
}

#[test]
fn txt_options_parse_known_keys_case_insensitively() {
  assert_eq!(
    parse_txt_options("authSource=admin&replicaSet=rs0&loadBalanced=true").expect("options"),
    TxtOptions {
      auth_source: Some("admin".to_string()),
      replica_set: Some("rs0".to_string()),
      load_balanced: Some(true),
    }
  );
}

#[test]
fn an_unknown_txt_option_names_the_rule() {
  let error = parse_txt_options("foo=bar").expect_err("unknown option");
  assert!(error.to_string().contains("does not allow"), "{error}");
}

#[test]
fn a_load_balanced_value_must_be_boolean() {
  let error = parse_txt_options("loadBalanced=yes").expect_err("not boolean");
  assert!(error.to_string().contains("true"), "{error}");
}

#[test]
fn an_srv_uri_is_expanded_to_seeds_txt_options_and_tls() {
  let srv = SrvUri::parse("mongodb+srv://user:secret@cluster.example.com/tasks?retryWrites=true")
    .expect("parse");
  assert_eq!(srv.host, "cluster.example.com");
  let targets = [
    SrvTarget {
      host: "ac-1.example.com".to_string(),
      port: 27017,
    },
    SrvTarget {
      host: "ac-2.example.com".to_string(),
      port: 27018,
    },
  ];
  let txt = TxtOptions {
    auth_source: Some("admin".to_string()),
    replica_set: Some("rs0".to_string()),
    load_balanced: None,
  };
  assert_eq!(
    srv.expand(&targets, Some(&txt)),
    "mongodb://user:secret@ac-1.example.com:27017,ac-2.example.com:27018/tasks?retryWrites=true&tls=true&authSource=admin&replicaSet=rs0"
  );
}

#[test]
fn explicit_uri_options_win_over_the_srv_defaults() {
  let srv =
    SrvUri::parse("mongodb+srv://cluster.example.com/?tls=false&authSource=other").expect("parse");
  let targets = [SrvTarget {
    host: "ac-1.example.com".to_string(),
    port: 27017,
  }];
  let txt = TxtOptions {
    auth_source: Some("admin".to_string()),
    replica_set: Some("rs0".to_string()),
    load_balanced: Some(true),
  };
  assert_eq!(
    srv.expand(&targets, Some(&txt)),
    "mongodb://ac-1.example.com:27017/?tls=false&authSource=other&replicaSet=rs0&loadBalanced=true"
  );
}

#[test]
fn a_host_only_uri_gains_the_slash_the_driver_requires() {
  let srv = SrvUri::parse("mongodb+srv://cluster.example.com").expect("parse");
  let targets = [SrvTarget {
    host: "ac-1.example.com".to_string(),
    port: 27017,
  }];
  assert_eq!(
    srv.expand(&targets, None),
    "mongodb://ac-1.example.com:27017/?tls=true"
  );
}

#[test]
fn txt_option_values_are_percent_encoded() {
  let srv = SrvUri::parse("mongodb+srv://cluster.example.com").expect("parse");
  let targets = [SrvTarget {
    host: "ac-1.example.com".to_string(),
    port: 27017,
  }];
  let txt = TxtOptions {
    auth_source: Some("admin/db".to_string()),
    replica_set: None,
    load_balanced: None,
  };
  assert_eq!(
    srv.expand(&targets, Some(&txt)),
    "mongodb://ac-1.example.com:27017/?tls=true&authSource=admin%2Fdb"
  );
}

#[test]
fn a_hostless_srv_uri_names_the_rule_without_echoing_the_credential() {
  let error = SrvUri::parse("mongodb+srv://user:secret@/tasks").expect_err("no host");
  assert!(error.to_string().contains("needs a hostname"), "{error}");
  assert!(!error.to_string().contains("secret"), "{error}");
}

#[test]
fn a_port_on_the_srv_host_names_the_rule() {
  let error = SrvUri::parse("mongodb+srv://cluster.example.com:27017").expect_err("port");
  assert!(
    error.to_string().contains("cannot specify a port"),
    "{error}"
  );
}

#[test]
fn direct_connection_is_refused_like_the_driver() {
  let error =
    SrvUri::parse("mongodb+srv://cluster.example.com/?directConnection=true").expect_err("direct");
  assert!(error.to_string().contains("directConnection"), "{error}");
}

#[test]
fn the_scheme_check_matches_the_driver_exactly() {
  assert!(is_srv_uri("mongodb+srv://cluster.example.com"));
  assert!(!is_srv_uri("mongodb://cluster.example.com"));
  // The driver's parser is case-sensitive; accepting more here would take a
  // URI the driver rejects down a different path.
  assert!(!is_srv_uri("MONGODB+SRV://cluster.example.com"));
}

// Live check over UDP: needs a nameserver, e.g. the Android emulator's
// `10.0.2.3`:
//   NOSQL_ORM_DNS_SERVER=10.0.2.3 cargo test -p nosql_orm --features mongo \
//     providers::mongo::dns::tests::a_live_nameserver
#[tokio::test]
async fn a_live_nameserver_answers_an_srv_query() {
  let Ok(server) = std::env::var("NOSQL_ORM_DNS_SERVER") else {
    return;
  };
  let server: IpAddr = server.parse().expect("NOSQL_ORM_DNS_SERVER must be an IP");
  // sip2sip.info publishes a stable `_sip._tcp` SRV record.
  let message = query(&[server], "_sip._tcp.sip2sip.info", RecordType::Srv)
    .await
    .expect("the nameserver answers");
  assert!(
    message
      .answers
      .iter()
      .any(|record| matches!(record.data, RecordData::Srv { .. })),
    "the fixture domain must still publish SRV records"
  );
}
