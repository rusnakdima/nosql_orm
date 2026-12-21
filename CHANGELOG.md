# Changelog

All notable changes to nosql_orm are documented here.

## [Unreleased]

Recent work (2026-11-20 → 2026-12-20); no release tag yet.

### Added
- `forge-sync` schemas CLI in the new hub-sync module.
- Collection routing across backends with mirrored writes.
- CouchDB, DynamoDB, Elasticsearch, etcd and InfluxDB providers wired; Redis keeps passwords.
- `BackendKind` names every SQL driver.
- A second writer on one JSON store root is refused.
- SQL rows convert with chrono and serde_json support.

### Changed
- Providers split by subject into owning modules: JSON, ClickHouse, InfluxDB, `structure.rs`, `json_tree`/repository, model traits and the core foundation.
- Storage contracts separated behind the existing API; the SQL capability set is deduped through a shared trait default.
- Query filter moved into its own module; duplicated helper names now have one meaning each.
- Public storage adapters and savepoint validation gained test coverage.
- Provider capabilities and architecture guides consolidated in `docs/`.

### Fixed
- `mongodb+srv` hub addresses resolve on Android: when the driver's resolver
  configuration (`/etc/resolv.conf`) is absent, the Mongo provider resolves
  SRV/TXT itself through the platform's DNS servers and expands the address
  for the driver. Desktop behaviour is unchanged.
- Case-insensitive substring matching restored for `Contains`.
- Storage keeps file modes, skips temporary non-record files, keeps cached records when a delete fails, surfaces strict collection read errors, and resolves collections from the canonical `data/` directory.
- MySQL collection names are read independently of the database name.
- Mongo filter and nested relation fixes.
- Removed the undeclared query profiling module.
