use super::strategy::{IdStrategy, IdStrategyKind};
use crate::error::{OrmError, OrmResult};
use std::sync::Arc;

pub struct IdGenerator {
  strategy: Arc<dyn IdStrategy>,
}

impl IdGenerator {
  pub fn new(strategy: impl IdStrategy + 'static) -> Self {
    Self {
      strategy: Arc::new(strategy),
    }
  }

  #[allow(clippy::should_implement_trait)]
  pub fn default() -> Self {
    Self::new(super::strategy::UuidStrategy)
  }

  /// Device-unique ids (UUID v4) for collections that sync across devices.
  /// This is also the default.
  pub fn with_uuid() -> Self {
    Self::new(super::strategy::UuidStrategy)
  }

  /// The historic local counter, kept for local-only collections.
  pub fn with_auto_increment() -> Self {
    Self::new(super::strategy::AutoIncrementStrategy::new())
  }

  /// Builds the strategy a name selects. The name comes from configuration
  /// at runtime, so one binary serves both synced and local collections
  /// without recompiling.
  pub fn from_kind(kind: IdStrategyKind) -> Self {
    match kind {
      IdStrategyKind::Uuid => Self::with_uuid(),
      IdStrategyKind::AutoIncrement => Self::with_auto_increment(),
      IdStrategyKind::Nanoid => Self::new(super::strategy::NanoidStrategy::new(21)),
    }
  }

  /// [`IdGenerator::from_kind`] for a string. An unknown name is an error
  /// that lists the accepted ones - never a silent fallback, because a
  /// mistyped strategy on a synced collection would mint colliding ids.
  pub fn from_name(name: &str) -> OrmResult<Self> {
    let kind = IdStrategyKind::from_name(name).ok_or_else(|| {
      OrmError::InvalidInput(format!(
        "unknown id strategy '{}'; expected one of: {}",
        name.trim(),
        IdStrategyKind::ALL
          .iter()
          .map(|kind| kind.as_str())
          .collect::<Vec<_>>()
          .join(", ")
      ))
    })?;
    Ok(Self::from_kind(kind))
  }

  pub async fn generate(&self) -> crate::error::OrmResult<String> {
    self.strategy.generate().await
  }

  pub fn is_valid(&self, id: &str) -> bool {
    self.strategy.is_valid(id)
  }
}

impl Clone for IdGenerator {
  fn clone(&self) -> Self {
    Self {
      strategy: self.strategy.clone(),
    }
  }
}

impl Default for IdGenerator {
  fn default() -> Self {
    Self::with_uuid()
  }
}
