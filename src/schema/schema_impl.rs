use crate::constraints::{ColumnDef, IndexDef};
use crate::error::OrmResult;
use crate::provider::AdminCommands;
use crate::schema::prefix::PrefixConfig;

#[derive(Debug, Clone)]
pub struct Schema {
  pub name: String,
  pub columns: Vec<ColumnDef>,
  pub indexes: Vec<IndexDef>,
  pub if_not_exists: bool,
}

impl Schema {
  pub fn new(name: &str) -> Self {
    Self {
      name: name.to_string(),
      columns: Vec::new(),
      indexes: Vec::new(),
      if_not_exists: true,
    }
  }

  pub fn add_column(mut self, column: ColumnDef) -> Self {
    self.columns.push(column);
    self
  }

  pub fn add_index(mut self, index: IndexDef) -> Self {
    self.indexes.push(index);
    self
  }

  pub fn if_not_exists(mut self) -> Self {
    self.if_not_exists = true;
    self
  }
}

// Prefix-aware schema administration.
//
// The collection methods exist only when a provider is attached
// (`SchemaManager::with_provider`): without one there is nothing to create a
// collection in, so `SchemaManager::new()` is a pure name mapper rather than
// a manager that silently reports success.
#[derive(Debug, Clone)]
pub struct SchemaManager<P = ()> {
  prefix_config: PrefixConfig,
  provider: P,
}

impl Default for SchemaManager<()> {
  fn default() -> Self {
    Self::new()
  }
}

impl SchemaManager<()> {
  pub fn new() -> Self {
    Self {
      prefix_config: PrefixConfig::default(),
      provider: (),
    }
  }
}

impl<P> SchemaManager<P> {
  pub fn with_prefix_config(mut self, config: PrefixConfig) -> Self {
    self.prefix_config = config;
    self
  }

  pub fn full_table_name(&self, collection: &str) -> String {
    self.prefix_config.apply(collection)
  }
}

impl<P: AdminCommands> SchemaManager<P> {
  pub fn with_provider(provider: P) -> Self {
    Self {
      prefix_config: PrefixConfig::default(),
      provider,
    }
  }

  pub async fn create_collection(&self, schema: &Schema) -> OrmResult<()> {
    let table_name = self.full_table_name(&schema.name);
    self.provider.create_collection(&table_name, None).await
  }

  pub async fn drop_collection(&self, name: &str) -> OrmResult<()> {
    let table_name = self.full_table_name(name);
    self.provider.drop_collection(&table_name).await
  }
}
