# SQL driver notes

Choose the feature and import from the [provider matrix](../03-provider.md).
Call `connect(address).await?` on the concrete type below.
CockroachDB and MariaDB use the PostgreSQL
and MySQL implementations respectively, including their dialect rules.
Every driver below also has a `BackendKind` (`mssql`, `oracle`, `duckdb`,
`clickhouse`) so the [runtime factory](../03-provider.md#runtime-factory)
can open it by name.

- **SQL Server** (`MssqlProvider`, `tiberius`) — one TDS connection per
  provider, so transactions share the session. `?` becomes `@P1…`,
  `TRUE`/`FALSE` become `1`/`0`, and
  `LIMIT n OFFSET m` becomes `OFFSET … ROWS FETCH NEXT … ROWS ONLY` (a
  constant `ORDER BY` is synthesized when the statement had none). TLS goes
  through `native-tls`, so a local container typically needs
  `TrustServerCertificate=true` in the ADO connection string. `drop_index`
  reports `NotSupported`: the shared statement carries no table name, which
  T-SQL requires. Connection string shape:
  `server=tcp:localhost,1433;user id=sa;password=…;TrustServerCertificate=true`.
- **Oracle** (`OracleProvider`) — the driver vendors ODPI-C, so the crate
  builds without Oracle software; the Oracle Client library is loaded when
  `connect` runs (DSN shape `user/password@//host:1521/service`). Booleans
  travel as `NUMBER(1)`, the generated DDL quotes its key column so case
  round-trips against the quoted reads, writes auto-commit outside an
  explicit transaction, and `DROP … IF EXISTS` is stripped (23c syntax).
- **DuckDB** (`DuckDbProvider`) — embedded, one connection per provider;
  introspection reads `duckdb_tables()`, `duckdb_columns()` and `duckdb_indexes()`.
- **ClickHouse** (`ClickHouseProvider`) — HTTP, no interactive transactions:
  `begin_transaction` reports `NotSupported`. `UPDATE` is
  rewritten to an `ALTER TABLE … UPDATE` mutation (row counts are read
  before the mutation runs, since the HTTP interface does not report them),
  `CREATE INDEX` becomes a `minmax` skip index (a `UNIQUE` request is
  refused rather than downgraded), and `CREATE TABLE` gains a MergeTree
  engine. Tests are `#[ignore]`d without a server.

## See also

- [07r-sql.md](07r-sql.md) — SQL utilities
