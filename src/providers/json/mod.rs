// The JSON provider, split by subject: configuration, the provider itself and
// one file per trait surface it implements.
mod admin;
mod config;
mod introspection;
mod lock;
mod provider;
mod storage;

pub use config::{JsonCacheConfig, JsonProviderConfig, RootLockMode};
pub use lock::{lock_store_root, StoreRootGuard};
pub use provider::JsonProvider;

#[cfg(test)]
mod tests;
