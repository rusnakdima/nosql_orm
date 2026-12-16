# nosql_orm

An async Rust ORM for document stores and SQL databases. Use `Repository<E, P>`
for typed records or `Storage` for JSON documents. The default build stores
collections in local files and needs no database server.

## Try it

From the crate directory, run the [JSON example](examples/json_example.rs):

```sh
cargo run --example json_example
```

The example creates a temporary directory, saves users and posts, then
loads their relations. With its `User` entity, a query looks like this:

```rust
use nosql_orm::prelude::{JsonProvider, Repository};

let provider = JsonProvider::new("./data").await?;
let users: Repository<User, _> = Repository::new(provider);
let adults = users.query().where_gt("age", 18).limit(10).find().await?;
```

To use the crate from a sibling project:

```toml
[dependencies]
nosql_orm = { path = "../nosql_orm" }
```

Add `features = ["sql-sqlite"]` to that dependency for SQLite alongside
JSON. See the [provider matrix](docs/03-provider.md) for feature names,
runtime selection and backend limitations.

## Documentation

- [Getting started](docs/01-introduction.md) — define an entity and save a record.
- [Guide index](docs/00-table-of-contents.md) — examples, features and API reference.
- [Architecture](docs/ARCHITECTURE.md) — how repositories, contracts and drivers fit together.

[MIT license](LICENSE)
