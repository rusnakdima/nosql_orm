# Vector / semantic search

`VectorSearchStorage<P>` wraps a `Storage` provider. Supply the embedding
for each document; the wrapper stores it alongside the other fields.

---

## Implemented API

```rust
use nosql_orm::vector_search::{DistanceMetric, VectorSearchStorage};

let store = VectorSearchStorage::new(inner)
  .with_embedding_field("_embedding")
  .with_metric(DistanceMetric::Cosine);

store.upsert_with_embedding("notes", doc, embedding).await?;
let hits = store.search_similar("notes", &query_vec, 10).await?; // (doc, distance)
```

- `DistanceMetric`: `Cosine`, `Euclidean`, `DotProduct` — each exposes
  `distance(a: &[f64], b: &[f64]) -> f64`.
- `search_similar` scores every document by its embedding field, sorts by
  ascending distance and truncates to `top_k`. Documents whose embedding is
  missing or of the wrong length are skipped, not errored.
- Despite its name, `upsert_with_embedding` calls the inner provider's
  `insert`; duplicate-ID behavior belongs to that provider.
- See [vector providers](08c-vector-dbs.md) for PostgreSQL and Redis.

Tested by `tests/test_new_features.rs::test_vector_search`.

## See also

- [07l-search.md](07l-search.md) — full-text search
- [07f-indexes.md](07f-indexes.md) — index infrastructure
