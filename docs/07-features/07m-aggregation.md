# Aggregation Pipeline

MongoDB-style aggregation stages executed in memory over a collection's
documents (`AggregationPipeline::execute_docs`) or by a provider that
supports `Storage::aggregate` (the JSON provider does).

---

## Stages

The actual `Stage` enum (`src/aggregation/pipeline.rs`):

```rust
pub enum Stage {
  Match(serde_json::Value),
  Group { id: Value, accumulators: HashMap<String, Value> },
  Sort { field: String, ascending: bool },
  Limit(u64),
  Skip(u64),
  Project(Value),
  ReplaceRoot { new_root: Value },
}
```

`Stage::to_value` emits the Mongo-style document (`$match`, `$group`,
`$sort`, `$limit`, `$skip`, `$project`, `$replaceRoot`) and
`Stage::from_value` parses it back; every stage round-trips.

## Parsing

`AggregationPipeline::try_from(Vec<Value>)` rejects an unknown stage with
`OrmError::InvalidInput` instead of silently dropping it. Sorting compares
values (numbers numerically, not as strings), and `$exists` checks key
presence: a missing field matches `$exists: false`, a present field matches
`$exists: true` even when its value is `null`.

## AggregationPipeline

```rust
pub struct AggregationPipeline {
  stages: Vec<Stage>,
}
```

Build one fluently (`match_stage`, `group`, `sort`, `limit`, `skip`,
`project`, `replace_root`, `build`) or parse a raw pipeline with
`try_from`. `execute(provider, collection)` reads the collection and runs
the stages; `execute_docs(docs)` runs them over documents already in hand.

There is no `Repository::aggregate` builder: call `Storage::aggregate` on a
provider, or `AggregationPipeline::execute`.

---

## Example

```rust
use nosql_orm::aggregation::AggregationPipeline;

let pipeline = AggregationPipeline::try_from(vec![
  serde_json::json!({"$match": {"status": "active"}}),
  serde_json::json!({"$sort": {"count": -1}}),
  serde_json::json!({"$limit": 10}),
])?;

let results = pipeline.execute_docs(docs).await?;
```
