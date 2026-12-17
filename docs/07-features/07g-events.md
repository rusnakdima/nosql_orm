# Events

Entity event listeners for repository mutations.

---

## Event types and events

`EventType` and `Event` are the plain descriptors (`src/events/event.rs`):

```rust
pub enum EventType {
  BeforeInsert,
  AfterInsert,
  BeforeUpdate,
  AfterUpdate,
  BeforeDelete,
  AfterDelete,
  BeforeQuery,
  AfterQuery,
}
```

There is no `Event<E>` wrapper; the listener receives the entity as a
`serde_json::Value`.

## EntityEventListener

```rust
#[async_trait]
pub trait EntityEventListener<E>: Send + Sync {
  async fn before_insert(&self, entity: &E) -> OrmResult<()>;
  async fn after_insert(&self, entity: &E) -> OrmResult<()>;
  async fn before_update(&self, entity: &E) -> OrmResult<()>;
  async fn after_update(&self, entity: &E) -> OrmResult<()>;
  async fn before_delete(&self, entity: &E) -> OrmResult<()>;
  async fn after_delete(&self, entity: &E) -> OrmResult<()>;
}
```

Listeners are registered on `EntityEvents` (weak references plus an optional
TTL, default 3600s) and attached to a repository with
`Repository::with_events(Arc<EntityEvents>)`.

## Which mutations dispatch

| Repository method | Events |
|---|---|
| `insert` | `after_insert` |
| `update`, `update_with_immutable`, `patch` | `before_update` + `after_update` |
| `delete` | `before_delete` + `after_delete` |
| `insert_many`, `update_many`, `delete_many` | none (bulk; no per-row dispatch) |
| `save_from_value`, `update_from_value` | none |
| `soft_delete`, `restore` (and their cascades) | none |

Cascade-internal writes also dispatch nothing. A listener that must see
every change should wrap the provider (see `ChangeCaptureStorage` in the
CDC module) rather than rely on repository events.

---

## Example

```rust
use nosql_orm::events::listener::{EntityEventListener, EntityEvents};
use nosql_orm::prelude::*;
use std::sync::Arc;

struct AuditListener;

#[async_trait::async_trait]
impl EntityEventListener<serde_json::Value> for AuditListener {
  async fn before_insert(&self, _entity: &serde_json::Value) -> OrmResult<()> {
    Ok(())
  }
  async fn after_insert(&self, entity: &serde_json::Value) -> OrmResult<()> {
    println!("inserted: {}", entity);
    Ok(())
  }
  async fn before_update(&self, _entity: &serde_json::Value) -> OrmResult<()> {
    Ok(())
  }
  async fn after_update(&self, entity: &serde_json::Value) -> OrmResult<()> {
    println!("updated: {}", entity);
    Ok(())
  }
  async fn before_delete(&self, _entity: &serde_json::Value) -> OrmResult<()> {
    Ok(())
  }
  async fn after_delete(&self, entity: &serde_json::Value) -> OrmResult<()> {
    println!("deleted: {}", entity);
    Ok(())
  }
}

let mut events = EntityEvents::new();
events.add_listener(AuditListener, None);
let repo = Repository::<User, _>::new(provider).with_events(Arc::new(events));
```
