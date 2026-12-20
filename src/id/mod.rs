pub mod generator;
pub mod strategy;

#[cfg(test)]
mod tests;

pub use generator::IdGenerator;
pub use strategy::{
  AutoIncrementStrategy, CustomStrategy, IdStrategy, IdStrategyKind, NanoidStrategy, UuidStrategy,
};
