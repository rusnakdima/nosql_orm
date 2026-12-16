# Vector database providers

Both providers fetch documents and score embeddings in process. `top_k`
limits the returned results, not the amount read from the database.

## PostgreSQL (`pgvector`)

[`PgVectorProvider`](../../src/pgvector.rs) wraps `PostgresProvider`.
Use `PgVectorProvider::connect(uri).await?` and store an array of numbers
in `_embedding` or the field selected by `with_embedding_field`.
`search_similar(collection, &query_vec, top_k)` ranks by cosine distance.
`setup_vector().await?` issues `CREATE EXTENSION IF NOT EXISTS vector`;
it does not create an index or move scoring into PostgreSQL.

## Redis (`redis-vector`)

`RedisVectorProvider` is a first-class provider over Redis: it stores the
embedding inside the document and answers nearest-neighbour queries directly.

```rust
use nosql_orm::providers::redis_vector::RedisVectorProvider;
use nosql_orm::vector_search::DistanceMetric;

let store = RedisVectorProvider::new("redis://127.0.0.1:6379").await?
  .with_prefix("myapp:")
  .with_embedding_field("_embedding")
  .with_metric(DistanceMetric::Cosine);

store.upsert_with_embedding("notes", doc, vec![0.1, 0.2, 0.3]).await?;
let hits = store.search_similar("notes", &query_vec, 10).await?; // (doc, distance)
```

It delegates `Storage`, `SchemaIntrospection`, `AdminCommands` and
`TransactionControl` to `RedisProvider`, including its lack of native
transaction support.

**No RediSearch required.** Scoring is done in process by delegating to
`VectorSearchStorage`, so the store works against a plain `redis-server`.
Documents with no embedding, or one of the wrong dimensionality, are skipped
rather than failing the search.

**Tests:** `tests/test_redis_vector_integration.rs` runs against a
live Redis — nearest-first ordering, `top_k` truncation, all three distance
metrics, custom embedding field, skipped malformed vectors, and the inherited
storage contract:

```bash
cargo test --features redis-vector --test test_redis_vector_integration -- --include-ignored
```

## See also

- [07t-vector-search.md](07t-vector-search.md) — vector/semantic search in entities
- [07l-search.md](07l-search.md) — full-text search
- [03-provider.md](../03-provider.md) — providers
