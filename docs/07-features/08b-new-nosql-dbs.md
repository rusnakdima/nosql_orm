# Document, key-value and time-series backends

See the [provider matrix](../03-provider.md) for the runtime names and
feature flags. The URL-only factory cannot pass a `ProviderConfig` option
map. Use `from_config(&config).await?` for driver-specific options.

## HTTP document stores

These drivers use `reqwest`. Their `find_many` paths select, sort and
paginate documents in memory, so a small `limit` does not imply a small
server read.

- [CouchDB](../../src/providers/couchdb.rs) uses a database per collection
  and reads `_all_docs`. Basic authentication can come from the base URL
  or the `username` and `password` options.
- [DynamoDB](../../src/providers/dynamodb.rs) uses a table per collection
  with `id` as the hash key. Collection reads use `Scan`. For signed requests
  configure `region`, `access_key` and `secret_key`, plus `session_token`
  when needed. `from_config` can also read the key pair from
  `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. `connect(endpoint)` alone
  uses dummy keys and `us-east-1`.
- [Elasticsearch](../../src/providers/elasticsearch.rs) uses an index per
  collection. The collection read asks `_search` for up to 10,000 hits
  **before** local filtering. `execute_raw` instead posts a JSON request
  to `_search`. `from_config` accepts `api_key` or basic credentials.

---

## etcd

`EtcdProvider` speaks etcd's gRPC API directly through `etcd-client`.

```rust
use nosql_orm::providers::etcd::EtcdProvider;

// one endpoint, or several comma-separated
let provider = EtcdProvider::connect("http://127.0.0.1:2379").await?;
// isolate namespaces by key prefix
let provider = provider.with_prefix("myapp/");
```

`EtcdProvider::from_config` uses `config.database` as the key prefix.

**Key layout.** A collection is a key prefix and a document is one key:
`{prefix}{collection}/{id}`. Because `/` is rejected in collection names the
prefix is unambiguous, so a single range read returns a whole collection —
no id-set bookkeeping the way `RedisProvider` needs it. A collection name
containing `/` is refused with `InvalidInput`.

**Operations:**

- `insert` is genuine insert-if-absent (etcd `Txn` compare on
  `create_revision == 0`); a duplicate id returns `Duplicate` and leaves the
  existing row untouched.
- `update` requires an existing document; replacing a missing one returns
  `NotFound` rather than silently inserting.
- `delete` reports whether the key existed, from one atomic round trip.
- `rename_collection` moves every document and drops the old prefix.
- `list_collections` / `describe_collection` / `get_collection_stats` derive
  counts, field names and sizes from the keys themselves.

**Limits:**

- `create_index` / `drop_index` / `list_indexes` → `NotSupported` (no index
  engine), so `Capability::Indexes` is not advertised.
- `execute_raw` → `NotSupported` (no query language); `aggregate` inherits
  the trait default `NotSupported`.
- `TransactionControl` → `NotSupported`. etcd's `Txn` is a single atomic
  request, not a session spanning requests, so there is no handle to
  begin/commit/rollback and no id is handed out that cannot undo anything.

**Tests:** `tests/test_etcd_integration.rs` runs the storage
contract, duplicate rejection, update-requires-existence, bulk counts,
introspection, capability honesty, transaction honesty, name validation and
rename. It is `#[ignore]`d and skips when no server is reachable:

```bash
ETCD_ENDPOINTS=http://127.0.0.1:2379 \
  cargo test --features etcd --test test_etcd_integration -- --include-ignored
```

---

## InfluxDB

`InfluxDbProvider` speaks InfluxDB's HTTP API through the `influxdb` crate.

```rust
use nosql_orm::providers::influxdb::InfluxDbProvider;

// the database is created if missing (CREATE DATABASE is idempotent)
let provider = InfluxDbProvider::connect("http://127.0.0.1:8086", "mydb").await?;
```

`InfluxDbProvider::from_config` accepts `username` and `password` or a
`token`. Unlike `connect`, it pings the endpoint without creating a database.

**Mapping onto a time-series store:**

| Document store | InfluxDB |
|---|---|
| collection | measurement |
| document id | tag `id` (indexed, so `WHERE id=…` is cheap) |
| document | field `doc`, the whole document as one JSON string |

The document lives in a single string field on purpose: a field is typed once
per measurement in InfluxDB, so a JSON blob sidesteps field-type conflicts and
carries arbitrary nested data. Filtering, sorting and pagination therefore
happen in memory after the read, exactly as `RedisProvider` and
`EtcdProvider` do.

**Updates:** InfluxDB has no unique document key, so writing an existing
id *appends* a second point instead of replacing it. Every read and every
count therefore goes through `LAST(doc) … GROUP BY id`, which keeps the newest
point per id and restores "one row per id". `count` and `find_many` are
asserted to agree after an update, because that is where a naive point count
would drift.

**Operations:**

- `insert` / `update` check existence first, so a duplicate id returns
  `Duplicate` and a missing one returns `NotFound` rather than inserting.
  The check and write are not atomic: concurrent writers can race.
- `delete` reports whether the document existed, then drops every point for
  that id.
- `execute_raw` runs **InfluxQL**. A `GROUP BY` returns one series per tag set
  and all of them are gathered, not just the first.
- Measurement names are double-quoted and ids are `quote_literal`-escaped, so
  a name like `my-meas.1` or an id containing quotes round-trips.

**Limits:**

- `create_index` / `list_indexes` → `NotSupported` (InfluxDB indexes its own
  series), so `Capability::Indexes` is not advertised.
- `aggregate` → `NotSupported`: it takes a Mongo-style pipeline, which
  InfluxQL cannot execute.
- `TransactionControl` → `NotSupported`: every write is applied on arrival,
  with no session to begin/commit/rollback.

**Tests:** `tests/test_influxdb_integration.rs` covers the storage
contract, count/read dedup after updates, duplicate rejection,
update-requires-existence, introspection, `execute_raw`, capability honesty,
measurement-name quoting, id-escaping, rename and name validation. It is
`#[ignore]`d and skips when no server answers:

```bash
cargo test --features influxdb --test test_influxdb_integration -- --include-ignored
```

Unit tests for the escaping helpers live in
`src/providers/influxdb/tests/mod.rs` — that is where the `"`-in-tag-value
regression is pinned down.

## See also

- [03-provider.md](../03-provider.md) — providers
- [07n-cdc.md](07n-cdc.md) — change data capture
- [07p-subscription.md](07p-subscription.md) — real-time subscriptions
