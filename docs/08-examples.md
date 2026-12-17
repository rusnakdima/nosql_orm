# Examples

Run these [examples](../examples/) from the crate directory. The MongoDB,
PostgreSQL and MySQL examples need a database server.

```bash
cargo run --example json_example
cargo run --example sql_example --features sql-sqlite
cargo run --example mongo_example --features mongo
cargo run --example sql_postgres_example --features sql-postgres
cargo run --example sql_mysql_example --features sql-mysql
```

---

## Example inventory

| Example | Features | Topic |
|---|---|---|
| `json_example.rs` | `json` (default) | CRUD + relations with JSON provider |
| `mongo_example.rs` | `mongo` | MongoDB CRUD |
| `sql_example.rs` | `sql-sqlite` | SQLite CRUD |
| `sql_postgres_example.rs` | `sql-postgres` | PostgreSQL CRUD |
| `sql_mysql_example.rs` | `sql-mysql` | MySQL CRUD |
| `soft_delete_example.rs` | default | Soft delete + restore |
| `schema_example.rs` | default | Schema / SQL columns |
| `projection_example.rs` | default | Field projection |
| `migrations_example.rs` | default | Migrations |
| `index_example.rs` | default | Indexes |
| `decorator_example.rs` | default | Macros / attributes |
| `relation_filter_example.rs` | default | Filtering relations |
| `todo_like.rs` | default | Todo-style app model with cascades |
| `todo_tasks_subtasks.rs` | default | Nested relations |
| `todo_with_all_relations.rs` | default | All relation types |
| `nested_relations_5_levels.rs` | default | Deep nesting |
| `deep_relation_loading.rs` | default | Relation loading |
| `derive_entity_test.rs` | default | Entity derive |
| `test_macro.rs` | default | Macro behaviour |
| `test_snake_case.rs` | default | Naming conversion |

For a short walkthrough, see [getting started](01-introduction.md).
For change capture, subscriptions, tenant isolation, encryption and vector
search, see the [wrapper tests](../tests/test_new_features.rs).

---

## Tips

- Use `tempfile::tempdir()` in examples/tests to avoid polluting disk.
- Set `NOSQL_ORM_DATA_DIR` to centralise JSON storage.
- Integration tests for Postgres/MySQL/Redis require live servers and are
  `#[ignore]`d.

---

## Next steps

- [09-api-reference.md](09-api-reference.md) — API reference
- [07-features/](07-features/) — Feature deep dives
