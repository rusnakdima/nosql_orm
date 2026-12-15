use super::*;
use crate::error::OrmError;

#[test]
fn a_backend_name_parses_to_its_kind() {
  assert_eq!(
    BackendKind::parse("PostgreSQL"),
    Some(BackendKind::Postgres)
  );
  assert_eq!(BackendKind::parse("mongo"), Some(BackendKind::Mongo));
  assert_eq!(BackendKind::parse("sqlite"), Some(BackendKind::Sqlite));
  assert_eq!(BackendKind::parse("memcached"), None);
}

#[test]
fn the_database_name_comes_from_the_path() {
  assert_eq!(
    database_from_url("mongodb://localhost:27017/orders"),
    Some("orders".to_string())
  );
  assert_eq!(database_from_url("mongodb://localhost:27017"), None);
}

#[test]
fn a_sqlite_scheme_is_stripped() {
  assert_eq!(strip_scheme("sqlite:///tmp/a.db", "sqlite://"), "/tmp/a.db");
  assert_eq!(strip_scheme("/tmp/a.db", "sqlite://"), "/tmp/a.db");
}

#[test]
fn every_supported_backend_round_trips_through_its_name() {
  for kind in [
    BackendKind::Json,
    BackendKind::Sqlite,
    BackendKind::Postgres,
    BackendKind::MySql,
    BackendKind::Mongo,
    BackendKind::Redis,
    BackendKind::CouchDb,
    BackendKind::DynamoDb,
    BackendKind::Elasticsearch,
    BackendKind::Etcd,
    BackendKind::InfluxDb,
  ] {
    assert_eq!(
      BackendKind::parse(kind.name()),
      Some(kind),
      "{}",
      kind.name()
    );
  }
}

#[test]
fn the_new_backend_aliases_parse_too() {
  assert_eq!(BackendKind::parse("Couch"), Some(BackendKind::CouchDb));
  assert_eq!(BackendKind::parse("dynamo"), Some(BackendKind::DynamoDb));
  assert_eq!(BackendKind::parse("ES"), Some(BackendKind::Elasticsearch));
  assert_eq!(BackendKind::parse(" Influx "), Some(BackendKind::InfluxDb));
  assert_eq!(BackendKind::parse("etcd3"), None);
}

#[test]
fn a_redis_password_without_a_user_keeps_its_password() {
  let parts = ConnectionParts {
    host: "redis.example".to_string(),
    password: "s3cret".to_string(),
    ..ConnectionParts::default()
  };
  assert_eq!(
    BackendKind::Redis.address(&parts),
    "redis://:s3cret@redis.example:6379"
  );
}

#[test]
fn a_redis_user_and_password_are_joined_by_a_colon() {
  let parts = ConnectionParts {
    host: "redis.example".to_string(),
    user: "default".to_string(),
    password: "s3cret".to_string(),
    ..ConnectionParts::default()
  };
  assert_eq!(
    BackendKind::Redis.address(&parts),
    "redis://default:s3cret@redis.example:6379"
  );
}

#[test]
fn no_credentials_means_no_userinfo() {
  let parts = ConnectionParts {
    host: "redis.example".to_string(),
    ..ConnectionParts::default()
  };
  assert_eq!(
    BackendKind::Redis.address(&parts),
    "redis://redis.example:6379"
  );
}

#[test]
fn every_new_backend_has_a_default_address() {
  let parts = ConnectionParts::default();
  assert_eq!(
    BackendKind::CouchDb.address(&parts),
    "http://localhost:5984"
  );
  assert_eq!(
    BackendKind::DynamoDb.address(&parts),
    "http://localhost:8000"
  );
  assert_eq!(
    BackendKind::Elasticsearch.address(&parts),
    "http://localhost:9200"
  );
  assert_eq!(BackendKind::Etcd.address(&parts), "http://localhost:2379");
  assert_eq!(
    BackendKind::InfluxDb.address(&parts),
    "http://localhost:8086"
  );
}

#[test]
fn an_explicit_port_and_database_beat_the_defaults() {
  let parts = ConnectionParts {
    host: "metrics.example".to_string(),
    port: Some(9999),
    database: "metrics".to_string(),
    ..ConnectionParts::default()
  };
  assert_eq!(
    BackendKind::InfluxDb.address(&parts),
    "http://metrics.example:9999/metrics"
  );
}

#[test]
fn a_url_path_is_split_from_the_endpoint() {
  assert_eq!(
    endpoint_from_url("http://127.0.0.1:8086/metrics"),
    "http://127.0.0.1:8086"
  );
  assert_eq!(
    endpoint_from_url("http://127.0.0.1:8086"),
    "http://127.0.0.1:8086"
  );
  assert_eq!(endpoint_from_url("127.0.0.1:8086"), "127.0.0.1:8086");
}

// The Ok type (`Arc<dyn StorageBackend>`) is not Debug, so unwrap_err is out.
async fn connect_error(kind: BackendKind, url: &str) -> OrmError {
  match connect_backend(kind, url).await {
    Err(error) => error,
    Ok(_) => panic!("{} unexpectedly connected to {}", kind.name(), url),
  }
}

#[tokio::test]
async fn an_unknown_backend_name_is_an_input_error() {
  match connect_by_name("memcached", "cache://localhost").await {
    Err(OrmError::InvalidInput(_)) => {}
    Err(other) => panic!("expected InvalidInput, got {:?}", other),
    Ok(_) => panic!("memcached must not connect"),
  }
}

#[tokio::test]
async fn a_backend_without_its_feature_reports_it() {
  let cases = [
    (
      BackendKind::CouchDb,
      "http://localhost:5984",
      cfg!(feature = "couchdb"),
    ),
    (
      BackendKind::DynamoDb,
      "http://localhost:8000",
      cfg!(feature = "dynamodb"),
    ),
    (
      BackendKind::Elasticsearch,
      "http://localhost:9200",
      cfg!(feature = "elasticsearch"),
    ),
    (
      BackendKind::Etcd,
      "http://localhost:2379",
      cfg!(feature = "etcd"),
    ),
    (
      BackendKind::InfluxDb,
      "http://localhost:8086",
      cfg!(feature = "influxdb"),
    ),
  ];
  for (kind, url, enabled) in cases {
    if enabled {
      continue;
    }
    match connect_error(kind, url).await {
      OrmError::NotSupported(message) => {
        assert!(message.contains(kind.name()), "{}", message);
      }
      other => panic!(
        "{} should report its missing feature, got {:?}",
        kind.name(),
        other
      ),
    }
  }
}

#[cfg(feature = "etcd")]
#[tokio::test]
async fn an_empty_etcd_endpoint_is_a_connection_error() {
  let err = connect_error(BackendKind::Etcd, "").await;
  assert!(matches!(err, OrmError::Connection(_)));
}
