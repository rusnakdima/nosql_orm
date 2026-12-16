# Getting started

The [JSON example](../examples/json_example.rs) works with the default
features. The following steps use its `User` type and run inside an async
function returning `OrmResult<()>`.

## Define a record

`Entity` maps the Rust type to a collection and gives the repository access
to its ID. `Repository::save` also requires validation. The `Validate`
derive works without a separate feature flag.

```rust
use nosql_orm::prelude::{Entity, EntityMeta, JsonProvider, Repository, Validate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Validate)]
struct User {
    id: Option<String>,
    name: String,
    email: String,
    age: u32,
}

impl Entity for User {
    fn meta() -> EntityMeta { EntityMeta::new("users") }
    fn get_id(&self) -> Option<String> { self.id.clone() }
    fn set_id(&mut self, id: String) { self.id = Some(id); }
}
```

For generated mappings, see the [derive guide](07-features/07a-macros.md).
The main crate re-exports `Model`, `OrmEntity` and `Validate` from its
`nosql_orm_derive` companion.

## Save and query

```rust
let dir = tempfile::tempdir()?;
let provider = JsonProvider::new(dir.path()).await?;
let users: Repository<User, _> = Repository::new(provider);

let saved = users.save(User {
    id: None,
    name: "Alice".into(),
    email: "alice@example.com".into(),
    age: 30,
}).await?;

let adults = users.query().where_gt("age", 18).limit(10).find().await?;
assert_eq!(adults[0].id, saved.id);
```

Keep `dir` alive while using the repository, or supply a persistent directory
instead. `save` chooses insert for `None` and update for `Some(id)`; it does
not try an insert after a failed update. Errors propagate through `?`.

## Change the storage

Replace the provider when constructing the repository. If the choice comes
from configuration, use the [runtime factory](03-provider.md) instead.
Check the provider's advertised capabilities before relying on optional
operations such as aggregation.

You can also wrap a provider before handing it to the repository. For
example, `ChangeCaptureStorage::new(provider)` records changes made through
the wrapper. See the [feature guides](07-features/README.md) for subscriptions,
tenant isolation, encryption and other wrappers.

Continue with [entities](02-entity.md) or [relations](06-relations.md).
