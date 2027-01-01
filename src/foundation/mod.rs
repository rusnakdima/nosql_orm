// Shared foundation: the error type, document helpers and the path-addressed
// JSON document store that every other module builds on.

pub mod document;
pub mod error;
#[cfg(target_os = "linux")]
pub mod replacement;
pub mod utils;
