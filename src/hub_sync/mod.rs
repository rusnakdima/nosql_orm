// Copy Forge schema documents between two hub MongoDB databases.
//
// All behavior lives in the library (`cli`, `env`, `sync`, `selection`); this
// module is the index. The `forge-sync` binary is a thin `main` over it and
// is gated on the `mongo` feature.

mod cli;
mod env;
mod selection;
mod sync;

pub use cli::{format_report, parse_args, Invocation, SyncArgs, SyncMode, HELP};
pub use env::{mask_uri, parse_env_lines, HubEnv, HUB_DATABASE_KEY, HUB_URI_KEY};
pub use selection::{validate_channel, Selection, CHANNELS, SCHEMA_COLLECTIONS};
pub use sync::{
  apply, document_id, plan, upsert_document, CollectionPlan, PlanTotals, SyncOptions, SyncPlan,
  UpsertOutcome,
};

#[cfg(all(test, feature = "json"))]
mod tests;
