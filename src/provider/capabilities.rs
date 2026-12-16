// A capability is an operation the provider may implement. Callers ask before
// calling; a provider that does not implement one returns NotSupported instead
// of pretending the call succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
  Transactions,
  Indexes,
  Aggregation,
  RawQueries,
}

impl Capability {
  pub const ALL: [Capability; 4] = [
    Capability::Transactions,
    Capability::Indexes,
    Capability::Aggregation,
    Capability::RawQueries,
  ];

  pub fn as_str(self) -> &'static str {
    match self {
      Capability::Transactions => "transactions",
      Capability::Indexes => "indexes",
      Capability::Aggregation => "aggregation",
      Capability::RawQueries => "raw_queries",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProviderCapabilities {
  transactions: bool,
  indexes: bool,
  aggregation: bool,
  raw_queries: bool,
}

impl ProviderCapabilities {
  // The conservative default: a provider that says nothing supports nothing.
  pub const fn none() -> Self {
    Self {
      transactions: false,
      indexes: false,
      aggregation: false,
      raw_queries: false,
    }
  }

  pub const fn all() -> Self {
    Self {
      transactions: true,
      indexes: true,
      aggregation: true,
      raw_queries: true,
    }
  }

  pub const fn with(self, capability: Capability) -> Self {
    let mut caps = self;
    match capability {
      Capability::Transactions => caps.transactions = true,
      Capability::Indexes => caps.indexes = true,
      Capability::Aggregation => caps.aggregation = true,
      Capability::RawQueries => caps.raw_queries = true,
    }
    caps
  }

  pub const fn supports(&self, capability: Capability) -> bool {
    match capability {
      Capability::Transactions => self.transactions,
      Capability::Indexes => self.indexes,
      Capability::Aggregation => self.aggregation,
      Capability::RawQueries => self.raw_queries,
    }
  }

  pub fn names(&self) -> Vec<&'static str> {
    Capability::ALL
      .iter()
      .filter(|c| self.supports(**c))
      .map(|c| c.as_str())
      .collect()
  }
}
