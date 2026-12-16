# nosql_orm guide

Start with the [README](../README.md) for installation and a runnable example.

## Using the library

1. [Getting started](01-introduction.md) — save and query a typed record.
2. [Entities](02-entity.md) — metadata, field mappings and derives.
3. [Providers](03-provider.md) — Cargo features, capabilities, configuration and runtime selection.
4. [Repositories](04-repository.md) — CRUD, queries and transaction bounds.
5. [Query builder](05-query-builder.md) — filters, ordering and projections.
6. [Relations](06-relations.md) — definitions and loading related records.
7. [Feature guides](07-features/README.md) — extensions, migrations, transactions and driver notes.
8. [Examples](08-examples.md) — runnable programs by topic.
9. [API reference](09-api-reference.md) — imports, types and errors.

## Working on the library

[Architecture](ARCHITECTURE.md) explains how a request reaches a driver,
which traits to implement and where to check conformance.
