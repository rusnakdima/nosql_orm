use super::{
  MySqlDialect, PostgresDialect, SqlDialectStrategy, SqlStorageAdapter, SqliteDialect,
  TransactionState,
};
use crate::error::OrmResult;
use crate::provider::TransactionId;
use crate::providers::sql::common::SqlProviderHelpers;
use crate::sql::types::SqlDialect;

#[test]
fn each_strategy_answers_its_own_dialect_questions() {
  assert_eq!(SqliteDialect::dialect(), SqlDialect::SQLite);
  assert_eq!(SqliteDialect::placeholder(2), "?");
  assert_eq!(SqliteDialect::quote_ident("name"), "\"name\"");
  assert_eq!(SqliteDialect::returning_clause(), "");

  assert_eq!(PostgresDialect::dialect(), SqlDialect::PostgreSQL);
  assert_eq!(PostgresDialect::placeholder(2), "$3");
  assert_eq!(PostgresDialect::quote_ident("name"), "\"name\"");
  assert_eq!(PostgresDialect::returning_clause(), " RETURNING *");

  assert_eq!(MySqlDialect::dialect(), SqlDialect::MySQL);
  assert_eq!(MySqlDialect::placeholder(2), "?");
  assert_eq!(MySqlDialect::quote_ident("name"), "`name`");
  assert_eq!(MySqlDialect::returning_clause(), "");
}

#[test]
fn adapter_exposes_the_strategy_through_the_helper_trait() {
  let pg = SqlStorageAdapter::<PostgresDialect>::new();
  assert_eq!(SqlProviderHelpers::dialect(&pg), SqlDialect::PostgreSQL);
  assert_eq!(SqlProviderHelpers::placeholder(&pg, 0), "$1");
  assert_eq!(
    SqlProviderHelpers::quote_identifier(&pg, "users"),
    "\"users\""
  );
  assert_eq!(SqlProviderHelpers::returning_clause(&pg), " RETURNING *");
  assert_eq!(pg.query_builder().dialect(), SqlDialect::PostgreSQL);

  let mysql = SqlStorageAdapter::<MySqlDialect>::default();
  assert_eq!(SqlProviderHelpers::placeholder(&mysql, 0), "?");
  assert_eq!(
    SqlProviderHelpers::quote_identifier(&mysql, "users"),
    "`users`"
  );
  assert_eq!(SqlProviderHelpers::returning_clause(&mysql), "");
}

#[tokio::test]
async fn transaction_state_is_one_shared_reserve_validate_clear_machine() -> OrmResult<()> {
  let adapter = SqlStorageAdapter::<SqliteDialect>::new();
  assert!(!adapter.is_transaction_active().await);

  let id = adapter.reserve_transaction("already active").await?;
  assert!(adapter.is_transaction_active().await);
  assert!(adapter.validate_transaction(&id).await.is_ok());

  let other = TransactionId::new("some-other-id".to_string());
  let mismatch = adapter.validate_transaction(&other).await.unwrap_err();
  assert!(mismatch.to_string().contains("Transaction ID mismatch"));

  let second = adapter
    .reserve_transaction("already active")
    .await
    .unwrap_err();
  assert!(second.to_string().contains("already active"));

  // Clones share the state: a cloned provider sees the same live transaction.
  let clone = adapter.clone();
  assert!(clone.is_transaction_active().await);
  clone.clear_transaction().await;
  assert!(!adapter.is_transaction_active().await);

  let none = adapter.validate_transaction(&id).await.unwrap_err();
  assert!(none.to_string().contains("No active transaction"));
  Ok(())
}

#[tokio::test]
async fn standalone_transaction_state_matches_the_adapter() -> OrmResult<()> {
  // Mssql, DuckDb and Oracle use TransactionState without SqlStorageAdapter;
  // it is the same reserve/validate/clear machine.
  let state = TransactionState::new();
  assert!(!state.is_active().await);

  let id = state.reserve("already active").await?;
  assert!(state.is_active().await);
  assert!(state.validate(&id).await.is_ok());

  let second = state.reserve("already active").await.unwrap_err();
  assert!(second.to_string().contains("already active"));

  let other = TransactionId::new("other".to_string());
  assert!(state.validate(&other).await.is_err());

  state.clear().await;
  assert!(!state.is_active().await);
  assert!(state.validate(&id).await.is_err());
  Ok(())
}
