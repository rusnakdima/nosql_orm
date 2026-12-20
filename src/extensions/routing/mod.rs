// Multi-database data routing: send a collection to a chosen backend and
// mirror its writes onto others.
//
// The configuration is data an app supplies at runtime (`RoutingConfig`),
// so nothing here knows an app's name or its collections. `RoutingStorage`
// wraps the named backends and implements the ordinary `Storage` contract:
// reads go to the routed backend only, writes go there first and are then
// copied to the configured mirrors.

mod config;
mod storage;

pub use config::RoutingConfig;
pub use storage::{MirrorPolicy, RoutingStorage};

#[cfg(all(test, feature = "json"))]
mod tests;
