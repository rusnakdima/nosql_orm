// Release preflight. Never log driver errors, credentials or principal names.
use nosql_orm::providers::mongo::{MongoProvider, PublicReaderStatus::*};
use std::{env, process::ExitCode};

#[tokio::main]
async fn main() -> ExitCode {
  let Ok(uri) = env::var("FORGE_HUB_URI") else {
    return ExitCode::FAILURE;
  };
  let name = env::var("FORGE_HUB_DATABASE").unwrap_or_default();
  if name.is_empty() || !uri.starts_with("mongodb+srv://") {
    eprintln!("Missing Atlas deployment settings");
    return ExitCode::FAILURE;
  }
  let Ok(db) = MongoProvider::connect(&uri, &name).await else {
    eprintln!("Invalid Atlas connection configuration");
    return ExitCode::FAILURE;
  };
  let reason = match db.public_reader_status().await {
    Ok(Ready) => return ExitCode::SUCCESS,
    Ok(WriteAccess) => "Atlas account has write or deletion privileges",
    Ok(OutsideScope) => "Atlas privileges extend beyond the eight schema collections",
    Ok(ExcessActions) => "Atlas privileges include unsupported actions",
    Ok(MissingRead) => "Atlas reader lacks find on one or more required schema collections",
    Ok(Unverifiable) => "Atlas did not return a usable privilege list",
    Err(_) => "Unable to verify effective Atlas privileges",
  };
  eprintln!("{reason}. Release blocked. Configure FORGE_PUBLIC_HUB_URI with a scoped reader.");
  ExitCode::FAILURE
}
