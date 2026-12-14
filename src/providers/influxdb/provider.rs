use super::line_protocol::{
  escape_field_string, escape_measurement, escape_tag, quote_literal, quote_measurement,
  LineProtocol,
};
use super::response::{docs_from_last_series, now_nanos, parse_response};
// InfluxDB provider — a native time-series backend (feature `influxdb`).
//
// InfluxDB is a time-series store, not a document store, so the mapping is:
//
//   * collection  -> measurement
//   * document id -> tag `id` (tags are indexed, so `WHERE id='..'` is cheap)
//   * document    -> field `doc`, the whole document as one JSON string
//
// Keeping the document in a single string field avoids InfluxDB's field-type
// conflicts (a field is typed once per measurement) and lets a document carry
// arbitrary nested JSON. Filtering, sorting and pagination therefore happen
// in memory after the read, exactly as `RedisProvider` and `EtcdProvider`
// do it.
//
// The one real mismatch with a document store: InfluxDB has no unique key, so
// writing the same id twice APPENDS a second point instead of replacing it.
// Every read therefore goes through `LAST(doc) ... GROUP BY id`, which keeps
// the newest point per id and makes a document store's "one row per id" hold
// again. `count` uses the same dedup so it agrees with `find_many`.
//
// Because there is no unique constraint, `insert` and `update` check
// existence first. That check-then-write is not atomic — etcd's `Txn`
// compare was — so a concurrent writer can still slip a duplicate in. It is
// documented rather than papered over.

use crate::error::{OrmError, OrmResult};
// (compare_values, generate_id now in kv_common)
use influxdb::{Client, ReadQuery};
use serde_json::Value;

// A measurement name is embedded in every query, so it is wrapped in double
// quotes with `\` and `"` escaped. Quoting also lets a name carry the `-`
// and `.` characters that InfluxQL would otherwise reject unquoted.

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
