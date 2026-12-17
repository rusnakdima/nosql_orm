#[cfg(any(feature = "sql-sqlite", feature = "sql-postgres"))]
use crate::providers::sql::utils::bytes_to_base64;
#[cfg(any(
  feature = "sql-sqlite",
  feature = "sql-mysql",
  feature = "sql-postgres"
))]
use serde_json::Value;

#[cfg(feature = "sql-sqlite")]
pub fn row_to_json_sqlite(row: &rusqlite::Row) -> Result<Value, rusqlite::Error> {
  use rusqlite::types::ValueRef;
  let mut map = serde_json::Map::new();

  let statement = row.as_ref();
  let names = statement.column_names();
  for (idx, name) in names.iter().enumerate() {
    let col_name = name.to_string();
    let value = match row.get_ref(idx) {
      Ok(ValueRef::Null) => serde_json::Value::Null,
      Ok(ValueRef::Integer(i)) => serde_json::json!(i),
      Ok(ValueRef::Real(f)) => serde_json::json!(f),
      Ok(ValueRef::Text(s)) => {
        serde_json::json!(std::str::from_utf8(s).unwrap_or(""))
      }
      Ok(ValueRef::Blob(b)) => {
        serde_json::json!(bytes_to_base64(b))
      }
      Err(e) => return Err(e),
    };
    map.insert(col_name, value);
  }

  Ok(serde_json::Value::Object(map))
}

#[cfg(feature = "sql-mysql")]
pub fn row_to_json_mysql(row: mysql_async::Row) -> Value {
  use mysql_async::Value as MySqlValue;

  let mut map = serde_json::Map::new();
  let columns = row.columns();
  let len = columns.len();

  #[allow(clippy::needless_range_loop)]
  for i in 0..len {
    if let Some(col) = columns.get(i) {
      let col_name = col.name_str().as_ref().to_string();
      // `Row::get::<T>` panics when the cell exists but cannot be converted
      // to T (e.g. a TEXT value probed as i64). `as_ref` is None for SQL
      // NULL; decode by variant instead of probing conversion types.
      let col_value = match row.as_ref(i) {
        None | Some(MySqlValue::NULL) => Value::Null,
        Some(MySqlValue::Bytes(bytes)) => match std::str::from_utf8(bytes) {
          Ok(s) => Value::String(s.to_string()),
          Err(_) => Value::Null,
        },
        Some(MySqlValue::Int(v)) => serde_json::json!(v),
        Some(MySqlValue::UInt(v)) => serde_json::json!(v),
        Some(MySqlValue::Float(v)) => serde_json::json!(v),
        Some(MySqlValue::Double(v)) => serde_json::json!(v),
        Some(MySqlValue::Date(year, month, day, 0, 0, 0, 0))
          if matches!(
            col.column_type(),
            mysql_async::consts::ColumnType::MYSQL_TYPE_DATETIME
              | mysql_async::consts::ColumnType::MYSQL_TYPE_TIMESTAMP
              | mysql_async::consts::ColumnType::MYSQL_TYPE_DATETIME2
              | mysql_async::consts::ColumnType::MYSQL_TYPE_TIMESTAMP2
          ) =>
        {
          Value::String(format!("{year:04}-{month:02}-{day:02} 00:00:00"))
        }
        Some(temporal @ (MySqlValue::Date(..) | MySqlValue::Time(..))) => {
          Value::String(temporal.as_sql(true).trim_matches('\'').to_owned())
        }
      };
      map.insert(col_name, col_value);
    }
  }

  serde_json::Value::Object(map)
}

#[cfg(feature = "sql-postgres")]
pub fn row_to_json_postgres(row: &tokio_postgres::Row) -> Value {
  use tokio_postgres::types::Type;
  let mut map = serde_json::Map::new();
  let columns = row.columns();
  for (i, col) in columns.iter().enumerate() {
    let col_name = col.name();
    let col_type = col.type_();
    // SQL NULL must decode as JSON null, never panic. A non-Option `get`
    // aborts the whole query on a single NULL cell (a table with nullable
    // user_id / created_at / updated_at columns triggers it).
    let json_val = match *col_type {
      Type::BOOL => row
        .get::<_, Option<bool>>(i)
        .map(|v| serde_json::json!(v))
        .unwrap_or(Value::Null),
      Type::INT4 => row
        .get::<_, Option<i32>>(i)
        .map(|v| serde_json::json!(v))
        .unwrap_or(Value::Null),
      Type::INT8 => row
        .get::<_, Option<i64>>(i)
        .map(|v| serde_json::json!(v))
        .unwrap_or(Value::Null),
      Type::FLOAT4 => row
        .get::<_, Option<f32>>(i)
        .map(|v| serde_json::json!(v))
        .unwrap_or(Value::Null),
      Type::FLOAT8 => row
        .get::<_, Option<f64>>(i)
        .map(|v| serde_json::json!(v))
        .unwrap_or(Value::Null),
      Type::TEXT | Type::VARCHAR => row
        .get::<_, Option<String>>(i)
        .map(Value::String)
        .unwrap_or(Value::Null),
      Type::JSON | Type::JSONB => row.get::<_, Option<Value>>(i).unwrap_or(Value::Null),
      Type::DATE => serde_json::json!(row
        .try_get::<_, Option<chrono::NaiveDate>>(i)
        .ok()
        .flatten()),
      Type::TIME => serde_json::json!(row
        .try_get::<_, Option<chrono::NaiveTime>>(i)
        .ok()
        .flatten()),
      Type::TIMESTAMP => serde_json::json!(row
        .try_get::<_, Option<chrono::NaiveDateTime>>(i)
        .ok()
        .flatten()),
      Type::TIMESTAMPTZ => serde_json::json!(row
        .try_get::<_, Option<chrono::DateTime<chrono::Utc>>>(i)
        .ok()
        .flatten()),
      Type::BYTEA => row
        .get::<_, Option<Vec<u8>>>(i)
        .map(|b| serde_json::json!(bytes_to_base64(&b)))
        .unwrap_or(Value::Null),
      _ => Value::Null,
    };
    map.insert(col_name.to_string(), json_val);
  }
  serde_json::Value::Object(map)
}
