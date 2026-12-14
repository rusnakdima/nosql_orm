// The JSON provider, split by subject: configuration, the provider itself and
// one file per trait surface it implements.
mod admin;
mod config;
mod introspection;
mod provider;
mod storage;

pub use config::{JsonCacheConfig, JsonProviderConfig};
pub use provider::JsonProvider;
