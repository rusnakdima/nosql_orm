# Query Logging

Log queries for debugging and monitoring.

---

## Architecture

The logging system uses a **wrapper pattern** for clean separation:

```rust
// Logging strategy trait - implemented by loggers (async)
#[async_trait]
pub trait LoggingStrategy {
    async fn log_start(&self, operation: &str, collection: &str);
    async fn log_complete(&self, operation: &str, collection: &str, duration_ms: u64, success: bool);
    async fn log_error(&self, operation: &str, collection: &str, error: &str);
}

// Generic wrapper that wraps any Storage with any LoggingStrategy
pub struct ProviderWrapper<P, L> {
    inner: P,
    logger: L,
}
```

---

## LoggingStrategy Trait

```rust
pub trait LoggingStrategy: Send + Sync {
    async fn log_start(&self, operation: &str, collection: &str);
    async fn log_complete(&self, operation: &str, collection: &str, duration_ms: u64, success: bool);
    async fn log_error(&self, operation: &str, collection: &str, error: &str);
}
```

### Implementations

| Logger | Description |
|--------|-------------|
| `FileQueryLogger` | Logs to file |
| `DbQueryLogger<P: Storage>` | Persists entries into a collection of any provider; trims to `retention_count` when `max_logs` is exceeded |
| `QueryLogger<P>` | Storage wrapper that traces every operation at `debug` on the `nosql_orm::query` target |

---

## ProviderWrapper

Wraps any `Storage` with logging:

```rust
// Create base provider
let json_provider = JsonProvider::new("./data").await?;

// Create logger
let file_logger = FileQueryLogger::new("./queries.log").await?;

// Wrap provider with logging
let wrapped = ProviderWrapper::new(json_provider, file_logger);

// Use wrapped provider - all operations are logged
let repo = Repository::<User, _>::new(wrapped);
```

### Chaining

Logging can be stacked:

```rust
let wrapped = ProviderWrapper::new(json_provider, file_logger);
let with_db_logging = ProviderWrapper::new(wrapped, db_logger);
```

---

## DbQueryLogger

Logs queries to a database collection:

```rust
use nosql_orm::logging::{DbQueryLogger, ProviderWrapper};

// Create provider
let json_provider = JsonProvider::new("./data").await?;

// Create DB logger (logs to "query_logs" collection). It takes a clone:
// the logger owns the provider it writes to.
let db_logger = DbQueryLogger::new(json_provider.clone())
    .with_max_logs(10_000)
    .with_retention_count(1_000);

// Wrap with logging
let wrapped = ProviderWrapper::new(json_provider, db_logger);

// All operations are logged to database
let repo = Repository::<User, _>::new(wrapped);
```

### Log Entry Structure

Each stored entry is a JSON document: `id`, `timestamp` (RFC 3339),
`level`, `operation`, `collection`, `document_id`, `duration_ms`,
`success`, `error`, `result_count` and, when present, `filter_summary`.

When the stored count exceeds `max_logs`, the oldest entries (by
`timestamp`, id as tiebreaker) are deleted until `retention_count` remain.

---

## FileQueryLogger

Logs to file with rotation:

```rust
use nosql_orm::logging::{FileQueryLogger, ProviderWrapper};

let file_logger = FileQueryLogger::new("./logs/queries.log").await?;
let wrapped = ProviderWrapper::new(provider, file_logger);
```

---

## QueryLogger (Tracing)

A `Storage` wrapper that emits one `tracing` event per operation (at
`debug` on the `nosql_orm::query` target) and forwards to the inner
provider. Enable the level in the application's subscriber to see them;
`disable()`/`enable()` toggle it at runtime.

```rust
use nosql_orm::logging::QueryLogger;

let logged = QueryLogger::new(provider);
let repo = Repository::<User, _>::new(logged);
```

---

## Usage Example

```rust
use nosql_orm::prelude::*;
use nosql_orm::logging::{FileQueryLogger, ProviderWrapper};

#[derive(Debug, Clone, Serialize, Deserialize, Model)]
#[table_name("users")]
pub struct User {
    pub id: Option<String>,
    pub name: String,
    pub email: String,
}

#[tokio::main]
async fn main() -> OrmResult<()> {
    // Setup with logging
    let provider = JsonProvider::new("./data").await?;
    let logger = FileQueryLogger::new("./queries.log").await?;
    let wrapped = ProviderWrapper::new(provider, logger);

    let repo = Repository::<User, _>::new(wrapped);

    // All operations are logged
    repo.save(User {
        id: None,
        name: "Alice".into(),
        email: "alice@example.com".into(),
    }).await?;

    let users = repo.find_all().await?;

    Ok(())
}
```

---

## Configuration

### Max Log Entries

```rust
let logger = DbQueryLogger::builder()
    .max_logs(10000)          // Maximum log entries
    .retention_count(1000)   // Entries to keep after cleanup
    .build(provider);
```

### Log Levels

Loggers support different levels:

```rust
// INFO - all operations
// DEBUG - detailed timing
// WARN - slow queries
// ERROR - failed operations
```

---

## Next Steps

- [07-features/07q-cache.md](07q-cache.md) - Query caching
- [07-features/07e-migrations.md](07e-migrations.md) - Migration system