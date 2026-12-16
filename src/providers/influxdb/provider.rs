use super::line_protocol::{
  escape_field_string, escape_measurement, escape_tag, quote_literal, quote_measurement,
  LineProtocol,
};
use super::response::{docs_from_last_series, now_nanos, parse_response};
use crate::error::{OrmError, OrmResult};
use influxdb::{Client, ReadQuery};
use serde_json::Value;

#[derive(Clone)]
pub struct InfluxDbProvider {
  pub(super) client: Client,
}

impl InfluxDbProvider {
  // `url` is the InfluxDB HTTP endpoint, `database` the database to work in.
  //   InfluxDbProvider::connect("http://127.0.0.1:8086", "mydb").await?
  //
  // Unlike the SQL providers, the database is created if it is missing:
  // `CREATE DATABASE` is idempotent in InfluxDB and a database is a cheap
  // namespace rather than a provisioned resource.
  pub async fn connect(url: impl AsRef<str>, database: impl AsRef<str>) -> OrmResult<Self> {
    let database = database.as_ref();
    let client = Client::new(url.as_ref(), database);

    // Ping first so a bad URL fails here rather than on the CREATE below.
    client
      .ping()
      .await
      .map_err(|e| OrmError::Connection(format!("InfluxDB ping failed: {}", e)))?;

    client
      .query(ReadQuery::new(format!(
        "CREATE DATABASE {}",
        quote_measurement(database)
      )))
      .await
      .map_err(|e| OrmError::Connection(format!("InfluxDB CREATE DATABASE failed: {}", e)))?;

    Ok(Self { client })
  }

  pub async fn from_config(config: &crate::provider::ProviderConfig) -> OrmResult<Self> {
    let database = config
      .database
      .clone()
      .unwrap_or_else(|| "nosql_orm".to_string());

    let mut client = Client::new(&config.connection, &database);
    if let (Some(user), Some(pass)) = (
      config.options.get("username"),
      config.options.get("password"),
    ) {
      client = client.with_auth(user, pass);
    } else if let Some(token) = config.options.get("token") {
      client = client.with_token(token);
    }

    let provider = Self { client };
    provider
      .client
      .ping()
      .await
      .map_err(|e| OrmError::Connection(format!("InfluxDB ping failed: {}", e)))?;
    Ok(provider)
  }

  // Read every document in a collection, newest point per id.
  pub(super) async fn read_all(&self, collection: &str) -> OrmResult<Vec<Value>> {
    crate::utils::validate_collection_simple(collection)?;
    let sql = format!(
      "SELECT LAST(doc) FROM {} GROUP BY id",
      quote_measurement(collection)
    );
    let body = self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB query failed: {}", e)))?;
    docs_from_last_series(parse_response(&body)?)
  }

  pub(super) async fn write_doc(&self, collection: &str, id: &str, doc: &Value) -> OrmResult<()> {
    crate::utils::validate_collection_simple(collection)?;
    let text = serde_json::to_string(doc)?;

    let line = format!(
      "{measurement},{tag_key}={tag_value} {field_key}={field_value} {time}",
      measurement = escape_measurement(collection),
      tag_key = escape_tag("id"),
      tag_value = escape_tag(id),
      field_key = escape_tag("doc"),
      field_value = escape_field_string(&text),
      time = now_nanos(),
    );

    self
      .client
      .query(LineProtocol(line))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB write failed: {}", e)))?;
    Ok(())
  }

  pub(super) async fn exists_id(&self, collection: &str, id: &str) -> OrmResult<bool> {
    crate::utils::validate_collection_simple(collection)?;
    let sql = format!(
      "SELECT LAST(doc) FROM {} WHERE id={} GROUP BY id",
      quote_measurement(collection),
      quote_literal(id)
    );
    let body = self
      .client
      .query(ReadQuery::new(sql))
      .await
      .map_err(|e| OrmError::Query(format!("InfluxDB query failed: {}", e)))?;
    Ok(!parse_response(&body)?.is_empty())
  }
}
