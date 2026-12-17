# SQL Utilities

SQL-specific types and query building.

---

## SqlColumnDef

```rust
pub struct SqlColumnDef {
    pub name: String,
    pub column_type: SqlColumnType,
    pub primary_key: bool,
    pub unique: bool,
    pub nullable: bool,
    pub default: Option<String>,
    pub check: Option<String>,
    pub references: Option<(String, String)>,
}

impl SqlColumnDef {
    pub fn new(name: &str, column_type: SqlColumnType) -> Self;
    pub fn primary_key(mut self) -> Self;
    pub fn unique(mut self) -> Self;
    pub fn nullable(mut self) -> Self;
    pub fn default(mut self, value: &str) -> Self;
    pub fn check(mut self, condition: &str) -> Self;
    pub fn references(mut self, table: &str, column: &str) -> Self;
}
```

## SqlColumnType

```rust
pub enum SqlColumnType {
    Integer,
    BigInt,
    SmallInt,
    Float,
    Double,
    Decimal(u8, u8),
    Boolean,
    Char(u32),
    VarChar(u32),
    Text,
    MediumText,
    LongText,
    Date,
    DateTime,
    Timestamp,
    TimestampTz,
    Time,
    Binary,
    Blob,
    Json,
    JsonB,
    Uuid,
    Serial,
    BigSerial,
}
```

## SqlDialect

```rust
pub enum SqlDialect {
    PostgreSQL,
    MySQL,
    SQLite,
}
```

## SqlQueryBuilder

```rust
pub struct SqlQueryBuilder { /* dialect */ }

impl SqlQueryBuilder {
  pub fn new(dialect: SqlDialect) -> Self;
  pub fn dialect(&self) -> SqlDialect;

  // Values as SQL text: display/explain paths only, never for execution.
  pub fn value_to_sql(&self, value: &Value) -> String;
  pub fn escape_string_literal(&self, value: &str) -> String;

  // Writes: `col = $1` clauses plus the values to bind.
  pub fn build_set_clause(
    &self,
    doc: &Value,
    exclude_fields: &[&str],
  ) -> OrmResult<(Vec<String>, Vec<Value>)>;

  // Filters: literal text (display) and the bound form providers execute.
  pub fn filter_to_sql(&self, filter: &Filter) -> OrmResult<String>;
  pub fn filter_to_sql_params(&self, filter: &Filter) -> OrmResult<(String, Vec<Value>)>;
  pub fn filter_to_sql_params_after(
    &self,
    filter: &Filter,
    params: Vec<Value>,
  ) -> OrmResult<(String, Vec<Value>)>;

  // Statements.
  pub fn build_insert(&self, table: &str, columns: &[&str], values_count: usize) -> String;
  pub fn build_select(
    &self,
    table: &str,
    filter: Option<&Filter>,
    projection: Option<&Projection>,
    order_by: Option<&[OrderBy]>,
    limit: Option<u32>,
    offset: Option<u64>,
    all_columns: Option<&[String]>,
  ) -> OrmResult<String>;
  pub fn build_create_index(&self, index: &SqlIndexDef) -> String;
}
```

---

## Example

```rust
use serde_json::json;

let builder = SqlQueryBuilder::new(SqlDialect::PostgreSQL);
let filter = Filter::Eq("status".to_string(), json!("active"));
let (where_clause, params) = builder.filter_to_sql_params(&filter)?;
let sql = format!("SELECT * FROM \"users\" WHERE {}", where_clause);

// sql:    SELECT * FROM "users" WHERE "status" = $1
// params: [ "active" ]
```