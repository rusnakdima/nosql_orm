# Hub schema sync (`forge-sync`)

> Status: **implemented** - the `forge-sync` binary ships in 0.10.0 behind
> the `mongo` feature.

Copy Forge schema documents from one hub database to another, e.g. to publish
content from a development hub to a production one.

```bash
forge-sync --from .env.dev --to .env.prod --channel release --app com.tcs.taskflow
forge-sync --from .env.dev --to .env.prod --channel release --all --apply
```

The env files use the app `.env` grammar (comments, `export`, quotes) and are
read for two keys only:

```dotenv
FORGE_HUB_URI=mongodb://user:password@127.0.0.1:27018/
FORGE_HUB_DATABASE=Schemas
```

The database is `FORGE_HUB_DATABASE` when present, else the database in the
URI path. Provider settings such as `FORGE_DATA_URI` are ignored.

## What it copies

Only the schema collections - `manifest`, `models`, `screens`, `workflows`,
`shells`, `layouts`, `widgets` and the platform's `content_modules` - and only
documents tagged with the requested `channel` (and `app_id`, with `--app`).
Documents are upserted by their `_id`; nothing is ever deleted from the target.
User data, provider configuration and `schema_commits` history are never read
or written.

## Safety

- `--dry-run` is the default; only `--apply` writes.
- The plan is computed against the target, so the report shows inserts,
  updates and unchanged documents per collection before anything happens.
- Every URI printed is masked: passwords, token-like userinfo and secret
  query parameters become `***`, and driver errors are scrubbed of the raw
  connection string before they are printed.

## See also

- [MongoDB provider](../03-provider.md)
- [Multi-database routing](07aa-multi-db-routing.md)
