use crate::error::{OrmError, OrmResult};
use crate::provider::StorageBackend;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
  Json,
  Sqlite,
  Postgres,
  MySql,
  Mssql,
  Oracle,
  DuckDb,
  ClickHouse,
  Mongo,
  Redis,
  CouchDb,
  DynamoDb,
  Elasticsearch,
  Etcd,
  InfluxDb,
}

impl BackendKind {
  pub fn parse(name: &str) -> Option<Self> {
    match name.trim().to_ascii_lowercase().as_str() {
      "json" | "file" | "local" => Some(Self::Json),
      "sqlite" | "sqlite3" => Some(Self::Sqlite),
      "postgres" | "postgresql" | "pg" => Some(Self::Postgres),
      // CockroachDB speaks the PostgreSQL wire protocol (`sql-cockroach`
      // is an alias of `sql-postgres`), so it parses to the same kind.
      "cockroach" | "cockroachdb" | "cockroach-db" => Some(Self::Postgres),
      "mysql" | "mariadb" => Some(Self::MySql),
      "mssql" | "sqlserver" | "sql-server" | "sql_server" | "sql server" => Some(Self::Mssql),
      "oracle" => Some(Self::Oracle),
      "duckdb" => Some(Self::DuckDb),
      "clickhouse" | "click-house" => Some(Self::ClickHouse),
      "mongo" | "mongodb" => Some(Self::Mongo),
      "redis" => Some(Self::Redis),
      "couchdb" | "couch" => Some(Self::CouchDb),
      "dynamodb" | "dynamo" => Some(Self::DynamoDb),
      "elasticsearch" | "elastic" | "es" => Some(Self::Elasticsearch),
      "etcd" => Some(Self::Etcd),
      "influxdb" | "influx" => Some(Self::InfluxDb),
      _ => None,
    }
  }

  pub fn name(self) -> &'static str {
    match self {
      Self::Json => "json",
      Self::Sqlite => "sqlite",
      Self::Postgres => "postgres",
      Self::MySql => "mysql",
      Self::Mssql => "mssql",
      Self::Oracle => "oracle",
      Self::DuckDb => "duckdb",
      Self::ClickHouse => "clickhouse",
      Self::Mongo => "mongodb",
      Self::Redis => "redis",
      Self::CouchDb => "couchdb",
      Self::DynamoDb => "dynamodb",
      Self::Elasticsearch => "elasticsearch",
      Self::Etcd => "etcd",
      Self::InfluxDb => "influxdb",
    }
  }
}

#[derive(Debug, Clone, Default)]
pub struct ConnectionParts {
  pub host: String,
  pub port: Option<u16>,
  pub database: String,
  pub user: String,
  pub password: String,
}

// A password without a user survives as `:password@` (the Redis URI form): a
// missing user must not silently drop the password and connect unauthenticated.
fn split_user_password(parts: &ConnectionParts) -> Option<String> {
  if parts.user.is_empty() && parts.password.is_empty() {
    return None;
  }
  let mut credentials = parts.user.clone();
  if !parts.password.is_empty() {
    credentials.push(':');
    credentials.push_str(&parts.password);
  }
  Some(credentials)
}

impl BackendKind {
  pub fn scheme(self) -> &'static str {
    match self {
      Self::Json => "",
      // The file-backed kinds and the two whose address is a driver DSN
      // (ADO string for SQL Server, EZConnect for Oracle) have no url scheme.
      Self::Sqlite | Self::DuckDb | Self::Mssql | Self::Oracle => "",
      Self::Postgres => "postgres://",
      Self::MySql => "mysql://",
      Self::ClickHouse => "http://",
      Self::Mongo => "mongodb://",
      Self::Redis => "redis://",
      Self::CouchDb | Self::DynamoDb | Self::Elasticsearch | Self::Etcd | Self::InfluxDb => {
        "http://"
      }
    }
  }

  pub fn default_port(self) -> Option<u16> {
    match self {
      Self::Postgres => Some(5432),
      Self::MySql => Some(3306),
      Self::Mssql => Some(1433),
      Self::Oracle => Some(1521),
      Self::ClickHouse => Some(8123),
      Self::Mongo => Some(27017),
      Self::Redis => Some(6379),
      Self::CouchDb => Some(5984),
      Self::DynamoDb => Some(8000),
      Self::Elasticsearch => Some(9200),
      Self::Etcd => Some(2379),
      Self::InfluxDb => Some(8086),
      Self::Json | Self::Sqlite | Self::DuckDb => None,
    }
  }

  pub fn address(self, parts: &ConnectionParts) -> String {
    match self {
      // A file-backed backend is addressed by the path itself.
      Self::Json => parts.database.clone(),
      Self::Sqlite | Self::DuckDb => {
        if parts.database.is_empty() {
          parts.host.clone()
        } else {
          parts.database.clone()
        }
      }
      // SQL Server takes an ADO connection string, not a url: the driver
      // parses `server=tcp:host,port` plus the credential keys. TLS policy
      // (`TrustServerCertificate`, a CA) is the caller's to add through a
      // full ADO string; the composed one keeps the driver default.
      Self::Mssql => {
        let port = parts.port.or(self.default_port()).unwrap_or(1433);
        let mut ado = format!("server=tcp:{},{}", host_or_localhost(parts), port);
        if !parts.user.is_empty() {
          ado.push_str(";user id=");
          ado.push_str(&ado_value(&parts.user));
        }
        if !parts.password.is_empty() {
          ado.push_str(";password=");
          ado.push_str(&ado_value(&parts.password));
        }
        if !parts.database.is_empty() {
          ado.push_str(";database=");
          ado.push_str(&ado_value(&parts.database));
        }
        ado
      }
      // Oracle takes an EZConnect DSN: `user/password@//host:port/service`.
      Self::Oracle => {
        let port = parts.port.or(self.default_port()).unwrap_or(1521);
        let service = if parts.database.is_empty() {
          String::new()
        } else {
          format!("/{}", parts.database)
        };
        format!(
          "{}/{}@//{}:{}{}",
          parts.user,
          parts.password,
          host_or_localhost(parts),
          port,
          service
        )
      }
      _ => {
        let host = host_or_localhost(parts);
        // SRV discovers the replica set and ports through DNS.
        let srv = self == Self::Mongo
          && (host.starts_with("mongodb+srv://")
            || (parts.port.is_none() && host.ends_with(".mongodb.net") && !host.contains("://")));
        let mut address = String::from(if srv { "mongodb+srv://" } else { self.scheme() });
        if let Some(credentials) = split_user_password(parts) {
          address.push_str(&credentials);
          address.push('@');
        }
        if srv {
          address.push_str(
            host
              .trim_start_matches("mongodb+srv://")
              .trim_end_matches('/'),
          );
        } else {
          address.push_str(host);
        }
        let port = parts.port.or(self.default_port()).filter(|_| !srv);
        if let Some(port) = port {
          address.push(':');
          address.push_str(&port.to_string());
        }
        if !parts.database.is_empty() {
          address.push('/');
          address.push_str(&parts.database);
        }
        address
      }
    }
  }
}

fn host_or_localhost(parts: &ConnectionParts) -> &str {
  if parts.host.is_empty() {
    "localhost"
  } else {
    &parts.host
  }
}

// ADO values are brace-quoted when they carry a parser special character
// (`;` `=` `:` `{` `\` `/` `[` `]`). A value holding `}` cannot be quoted
// (the format has no escape), so it is passed through and the driver's error
// (or the failed login) names the shape instead of a silently truncated value.
fn ado_value(value: &str) -> String {
  if value.contains([';', '=', ':', '{', '\\', '/', '[', ']']) && !value.contains('}') {
    format!("{{{}}}", value)
  } else {
    value.to_string()
  }
}

/// Open a health-check connection without creating a missing SQLite file.
pub async fn connect_backend_for_test(
  kind: BackendKind,
  url: &str,
) -> OrmResult<Arc<dyn StorageBackend>> {
  #[cfg(feature = "sql-sqlite")]
  if kind == BackendKind::Sqlite {
    let path = strip_scheme(url, "sqlite://");
    return Ok(Arc::new(
      crate::providers::sql::SqliteProvider::open(path, true).await?,
    ));
  }
  connect_backend(kind, url).await
}

/// Reopen a saved database for normal use. A moved SQLite file must
/// not silently become a new empty database, even if removed during open.
pub async fn connect_existing_backend_in_database(
  kind: BackendKind,
  url: &str,
  target: &str,
) -> OrmResult<Arc<dyn StorageBackend>> {
  #[cfg(feature = "sql-sqlite")]
  if kind == BackendKind::Sqlite && target.is_empty() {
    let path = strip_scheme(url, "sqlite://");
    return Ok(Arc::new(
      crate::providers::sql::SqliteProvider::open_existing(path).await?,
    ));
  }
  connect_backend_in_database(kind, url, target).await
}

pub async fn connect_backend(kind: BackendKind, url: &str) -> OrmResult<Arc<dyn StorageBackend>> {
  connect_backend_in_database(kind, url, "").await
}

/// Keep the saved URI (including its authentication database) intact. Only a
/// database visible through that connection may override the configured one.
pub async fn connect_backend_in_database(
  kind: BackendKind,
  url: &str,
  target: &str,
) -> OrmResult<Arc<dyn StorageBackend>> {
  if !target.is_empty() && kind != BackendKind::Mongo {
    return Err(OrmError::InvalidInput(
      "Database switching requires MongoDB".into(),
    ));
  }
  let _ = url;
  match kind {
    BackendKind::Json => {
      #[cfg(feature = "json")]
      {
        let provider = crate::providers::json::JsonProvider::new(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "json"))]
      {
        Err(missing_feature("json"))
      }
    }
    BackendKind::Sqlite => {
      #[cfg(feature = "sql-sqlite")]
      {
        let path = strip_scheme(url, "sqlite://");
        let provider = crate::providers::sql::SqliteProvider::connect(path).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-sqlite"))]
      {
        Err(missing_feature("sqlite"))
      }
    }
    BackendKind::Postgres => {
      #[cfg(feature = "sql-postgres")]
      {
        let provider = crate::providers::sql::PostgresProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-postgres"))]
      {
        Err(missing_feature("postgres"))
      }
    }
    BackendKind::MySql => {
      #[cfg(feature = "sql-mysql")]
      {
        let provider = crate::providers::sql::MySqlProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-mysql"))]
      {
        Err(missing_feature("mysql"))
      }
    }
    BackendKind::Mssql => {
      #[cfg(feature = "sql-mssql")]
      {
        let provider = crate::providers::sql::MssqlProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-mssql"))]
      {
        Err(missing_feature("mssql"))
      }
    }
    BackendKind::Oracle => {
      #[cfg(feature = "sql-oracle")]
      {
        let provider = crate::providers::sql::OracleProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-oracle"))]
      {
        Err(missing_feature("oracle"))
      }
    }
    BackendKind::DuckDb => {
      #[cfg(feature = "sql-duckdb")]
      {
        let path = strip_scheme(url, "duckdb://");
        let provider = crate::providers::sql::DuckDbProvider::connect(path).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-duckdb"))]
      {
        Err(missing_feature("duckdb"))
      }
    }
    BackendKind::ClickHouse => {
      #[cfg(feature = "sql-clickhouse")]
      {
        let provider = crate::providers::sql::ClickHouseProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "sql-clickhouse"))]
      {
        Err(missing_feature("clickhouse"))
      }
    }
    BackendKind::Mongo => {
      #[cfg(feature = "mongo")]
      {
        let database = database_from_url(url).unwrap_or_else(|| "nosql_orm".to_string());
        let switching = !target.is_empty() && target != database;
        let selected = if switching { target } else { &database };
        let provider = crate::providers::mongo::MongoProvider::connect(url, selected).await?;
        if switching
          && !StorageBackend::list_databases(&provider)
            .await?
            .iter()
            .any(|db| db == target)
        {
          return Err(OrmError::InvalidInput(
            "Database is unavailable on this connection".into(),
          ));
        }
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "mongo"))]
      {
        Err(missing_feature("mongodb"))
      }
    }
    BackendKind::Redis => {
      #[cfg(feature = "redis")]
      {
        let provider = crate::providers::redis::RedisProvider::new(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "redis"))]
      {
        Err(missing_feature("redis"))
      }
    }
    BackendKind::CouchDb => {
      #[cfg(feature = "couchdb")]
      {
        let provider = crate::providers::couchdb::CouchDbProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "couchdb"))]
      {
        Err(missing_feature("couchdb"))
      }
    }
    BackendKind::DynamoDb => {
      #[cfg(feature = "dynamodb")]
      {
        // The url is the endpoint only: region and credentials are provider
        // options, which connect_backend's url-only signature cannot carry.
        let provider = crate::providers::dynamodb::DynamoDbProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "dynamodb"))]
      {
        Err(missing_feature("dynamodb"))
      }
    }
    BackendKind::Elasticsearch => {
      #[cfg(feature = "elasticsearch")]
      {
        let provider = crate::providers::elasticsearch::ElasticsearchProvider::connect(url).await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "elasticsearch"))]
      {
        Err(missing_feature("elasticsearch"))
      }
    }
    BackendKind::Etcd => {
      #[cfg(feature = "etcd")]
      {
        // The path of the url names the key prefix, not part of the endpoint.
        let provider =
          crate::providers::etcd::EtcdProvider::connect(endpoint_from_url(url)).await?;
        let provider = match database_from_url(url) {
          Some(prefix) => provider.with_prefix(&prefix),
          None => provider,
        };
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "etcd"))]
      {
        Err(missing_feature("etcd"))
      }
    }
    BackendKind::InfluxDb => {
      #[cfg(feature = "influxdb")]
      {
        // The influxdb client appends /ping and /query to its url, so the
        // endpoint keeps the authority only and the path names the database.
        let database = database_from_url(url).unwrap_or_else(|| "nosql_orm".to_string());
        let provider =
          crate::providers::influxdb::InfluxDbProvider::connect(endpoint_from_url(url), database)
            .await?;
        Ok(Arc::new(provider))
      }
      #[cfg(not(feature = "influxdb"))]
      {
        Err(missing_feature("influxdb"))
      }
    }
  }
}

// Called by every match arm whose backend feature is disabled.
#[cfg(not(all(
  feature = "json",
  feature = "sql-sqlite",
  feature = "sql-postgres",
  feature = "sql-mysql",
  feature = "sql-mssql",
  feature = "sql-oracle",
  feature = "sql-duckdb",
  feature = "sql-clickhouse",
  feature = "mongo",
  feature = "redis",
  feature = "couchdb",
  feature = "dynamodb",
  feature = "elasticsearch",
  feature = "etcd",
  feature = "influxdb",
)))]
fn missing_feature(kind: &str) -> OrmError {
  OrmError::NotSupported(format!(
    "the {} backend is not available: enable the matching nosql_orm feature",
    kind
  ))
}

pub async fn connect_by_name(name: &str, url: &str) -> OrmResult<Arc<dyn StorageBackend>> {
  let kind = BackendKind::parse(name)
    .ok_or_else(|| OrmError::InvalidInput(format!("unknown backend: {}", name)))?;
  connect_backend(kind, url).await
}

#[cfg(any(feature = "sql-sqlite", feature = "sql-duckdb", test))]
fn strip_scheme<'a>(url: &'a str, scheme: &'a str) -> &'a str {
  url.strip_prefix(scheme).unwrap_or(url)
}

#[cfg(any(feature = "mongo", feature = "etcd", feature = "influxdb", test))]
fn database_from_url(url: &str) -> Option<String> {
  let path = url.split_once("://").map(|(_, rest)| rest)?;
  let name = path.split('/').nth(1)?.split('?').next()?;
  if name.is_empty() {
    None
  } else {
    Some(name.to_string())
  }
}

// The authority of a url without its path: the http-based providers that read
// the path as a database (or key prefix) need the bare endpoint.
#[cfg(any(feature = "etcd", feature = "influxdb", test))]
fn endpoint_from_url(url: &str) -> &str {
  let Some((_, rest)) = url.split_once("://") else {
    return url;
  };
  match rest.find('/') {
    Some(index) => &url[..url.len() - rest.len() + index],
    None => url,
  }
}

#[cfg(test)]
mod tests;
