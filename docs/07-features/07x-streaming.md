# Streaming results

The default `Storage::find_stream` loads the result set before yielding
documents. Use `Repository::find_stream` to request typed records in
batches. A provider may still read a whole collection to serve each batch.

---

## Implemented API

```rust
use futures::StreamExt;

// Storage trait — every provider inherits the default
let mut stream = storage.find_stream("tasks", Some(filter.clone()));
while let Some(row) = stream.next().await {
  process(row?);
}

// Repository — typed, batched (default batch size 100)
let mut stream = repo.find_stream(Some(filter), skip, limit, sort_by, sort_asc).await?;
while let Some(entity) = stream.next_item().await? {
  process_entity(entity);
}
```

- `Storage::find_stream` returns
  `Pin<Box<dyn Stream<Item = OrmResult<Value>> + Send>>`. The default
  collects once and streams the results; providers may override for native
  cursor support.
- `Repository::find_stream` returns `QueryStream<E, P>`, which fetches in
  batches of `batch_size` (default 100, set with `with_batch_size`).

Tested by `tests/test_new_features.rs::test_streaming`.

## See also

- [04-repository.md](../04-repository.md) — Repository
- [05-query-builder.md](../05-query-builder.md) — QueryBuilder
