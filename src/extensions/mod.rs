// Optional wrappers and helpers that extend a `Storage` (change capture,
// subscriptions, tenant scoping, encryption, sync, vector search).
//
// They are grouped here so the crate root stays a thin index; the old
// root-level module paths are re-exported from `lib.rs` and keep working.

pub mod cdc;
pub mod encryption;
pub mod routing;
pub mod subscription;
pub mod sync;
pub mod tenant;
pub mod vector_search;
