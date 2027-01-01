pub mod admin_types;
pub mod aggregation;
pub mod batch;
pub mod cascade;
pub mod constraints;
#[cfg(feature = "embedded")]
pub mod embedded;
pub mod entity;
pub mod events;
pub mod id;
#[cfg(feature = "inheritance")]
pub mod inheritance;
#[cfg(feature = "lazy")]
pub mod lazy;
pub mod migrations;
pub mod nosql_index;
pub mod provider;
pub mod query;
pub mod relations;
pub mod repository;
pub mod schema;
pub mod search;
pub mod sql;
pub mod structure;
pub mod validators;

pub mod extensions;
pub mod hub_sync;
pub mod macros;
pub mod transactions;

// Compatibility: the pre-grouping module paths stay valid.
pub use extensions::{cdc, encryption, routing, subscription, sync, tenant, vector_search};
pub use transactions::{mongo_tx, redis_tx, write_buffer};

mod foundation;
#[cfg(target_os = "linux")]
pub use foundation::replacement;
pub use foundation::{document, error, utils};

mod model;
pub use model::{field_meta, model_helper, soft_delete, timestamps};

pub use batch::BatchResult;
pub use cdc::{ChangeCaptureStorage, ChangeEvent, ChangeOp};
pub use document::JsonDocumentStore;
pub use encryption::{EncryptedStorage, EnvKeyProvider, KeyProvider, StaticKeyProvider};
pub use model_helper::{ModelHelper, WithValidation};
pub use mongo_tx::MongoTxStorage;
#[cfg(feature = "pgvector")]
pub use pgvector::PgVectorProvider;
pub use redis_tx::RedisTxStorage;
pub use routing::{MirrorPolicy, RoutingConfig, RoutingStorage};
pub use subscription::{SubscribedStorage, Subscription, SubscriptionFilter, SubscriptionManager};
pub use sync::{DrainReport, PullAllReport, PullReport, SyncConfig, SyncEngine, SyncStorage};
pub use tenant::TenantStorage;
pub use vector_search::{DistanceMetric, VectorSearchStorage};

pub use entity::Entity;
pub use entity::EntityMeta;
pub use entity::FrontendProjection;
pub use entity::{
  Accessors, CastType, ComputedField, EntityAccessors, EntityMutators, MutatorDef, Mutators,
  MutatorsExecutor,
};
pub use timestamps::Timestamps;

pub mod logging;
pub mod providers;

// Canonical path: `providers::FallbackProvider`; re-exported at the root for
// compatibility.
pub use providers::FallbackProvider;

#[cfg(feature = "sql-clickhouse")]
pub use providers::sql::ClickHouseProvider;
#[cfg(feature = "sql-duckdb")]
pub use providers::sql::DuckDbProvider;
#[cfg(feature = "sql-mssql")]
pub use providers::sql::MssqlProvider;
#[cfg(feature = "sql-oracle")]
pub use providers::sql::OracleProvider;

#[cfg(feature = "couchdb")]
pub use new_providers::CouchDbProvider;
#[cfg(feature = "dynamodb")]
pub use new_providers::DynamoDbProvider;
#[cfg(feature = "elasticsearch")]
pub use new_providers::ElasticsearchProvider;
#[cfg(feature = "etcd")]
pub use new_providers::EtcdProvider;
#[cfg(feature = "influxdb")]
pub use new_providers::InfluxDbProvider;

#[cfg(feature = "redis-vector")]
pub use new_providers::RedisVectorProvider;

#[cfg(feature = "query_cache")]
pub mod cache;
pub use providers::new_providers;
#[cfg(feature = "pgvector")]
pub mod pgvector;

pub use nosql_orm_derive::Model;
pub use nosql_orm_derive::ModelHelper;
pub use nosql_orm_derive::OrmEntity;
pub use nosql_orm_derive::Validate;

// Re-exported for the exported macros, which must not rely on the caller
// importing serde_json.
#[doc(hidden)]
pub use serde_json;

pub use aggregation::{
  Aggregation, AggregationPipeline, GroupStage, LimitStage, MatchStage, ProjectStage, SkipStage,
  SortStage, Stage,
};
pub use cascade::{CascadeManager, CascadeSpec};
pub use constraints::{
  CheckConstraintDef, ColumnConstraint, ColumnDef, ColumnType, IndexDef, IndexType,
  UniqueConstraintDef,
};
#[cfg(feature = "embedded")]
pub use embedded::{EmbedExt, Embedded, EmbeddedMeta, Embedder};
pub use events::watch::{
  watch, watch_polling, ChangeFeed, Watch, WatchConfig, WatchMode, DEFAULT_EVENT_BUFFER,
  DEFAULT_POLL_INTERVAL,
};
pub use events::{EntityEventListener, EntityEvents, Event, EventType};
#[cfg(feature = "inheritance")]
pub use inheritance::{Discriminator, DiscriminatorValue, Inheritance, InheritanceType};
#[cfg(feature = "lazy")]
pub use lazy::{Lazy, LazyLoader, LazyMany, LazyRelation};
pub use migrations::migration::{JsonMigration, Migration, MigrationMeta, SqlMigration};
pub use migrations::runner::MigrationRunner;
pub use schema::{PrefixConfig, PrefixHolder, Schema, SchemaManager};
pub use soft_delete::{SoftDeletable, SoftDeleteExt};
pub use structure::{
  affected_collections, blocking_violations, load_manifest as load_structure_manifest,
  parse_manifest as parse_structure_manifest, validate_records, CollectionStructure,
  FieldStructure, IndexDeclaration, OwnedChild, StructureError, StructureManifest, StructureMode,
  StructureSeverity, StructureViolation, StructureViolationCode, UniqueConstraint,
  STRUCTURE_SCHEMA_VERSION,
};
pub use validators::{
  EmailValidator, FieldValidator, LengthValidator, PatternValidator, RangeValidator,
  ValidationError, ValidationResult,
};

pub use sql::{
  SqlColumnDef, SqlColumnType, SqlDialect, SqlIndexDef, SqlIndexType, SqlPrimaryKey,
  SqlQueryBuilder, SqlTableDef,
};

pub mod prelude {
  pub use crate::admin_types::{
    CollectionMeta, CollectionSchema, CollectionStats, ConnectionHealth, IndexInfo, PoolStats,
    RawResult, TransactionId,
  };
  pub use crate::entity::{Entity, EntityMeta, FrontendProjection};
  pub use crate::error::{OrmError, OrmResult};
  pub use crate::field_meta::{
    EntityFieldMeta, EntityFields, FieldMeta, FieldType, RelationFieldType, RelationMeta,
    ValidateMeta, ValidatorType,
  };
  pub use crate::provider::{
    AdminCommands, ProviderConfig, SavepointControl, SchemaIntrospection, Storage, StorageBackend,
    TransactionControl,
  };
  pub use crate::query::{Filter, OrderBy, Projection, QueryBuilder, SortDirection};
  pub use crate::relations::{
    get_collection_relations, get_relation_def, register_collection_relations,
    register_relations_for_entity, ManyToMany, ManyToOne, OneToMany, OneToOne, RelationDef,
    RelationLoader, RelationType, RelationValue, WithLoaded, WithRelations,
  };
  pub use crate::repository::{RelationRepository, Repository, SyncResult};
  pub use crate::soft_delete::SoftDeletable;

  #[cfg(feature = "json")]
  pub use crate::providers::json::JsonProvider;

  #[cfg(feature = "json")]
  pub use crate::providers::json_tree::JsonTreeProvider;

  pub use crate::validators::{
    EmailValidator, EntityValidator, EnumValidator, FieldValidator, LengthValidator,
    PatternValidator, RangeValidator, ValidationError, ValidationResult,
  };

  pub use crate::logging;

  #[cfg(feature = "redis")]
  pub use crate::providers::redis::RedisProvider;

  pub use crate::nosql_index::{IndexManager, NosqlIndex, NosqlIndexInfo, NosqlIndexType};
  pub use crate::timestamps::{apply_timestamps, Timestamps};
  pub use crate::Validate;

  #[cfg(feature = "sql-postgres")]
  pub use crate::providers::sql::PostgresProvider;

  #[cfg(feature = "sql-sqlite")]
  pub use crate::providers::sql::SqliteProvider;

  #[cfg(feature = "sql-mysql")]
  pub use crate::providers::sql::MySqlProvider;

  #[cfg(feature = "query_cache")]
  pub use crate::cache::{CacheStats, CachedResult, QueryCache, QueryCacheConfig};

  pub use crate::macros::{
    and_filter, eq_filter, gt_filter, gte_filter, in_filter, is_not_null_filter, is_null_filter,
    lt_filter, lte_filter, ne_filter, not_filter, or_filter,
  };
}
