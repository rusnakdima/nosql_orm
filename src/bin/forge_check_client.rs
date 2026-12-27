// Release preflight. Never log driver errors, credentials or principal names.
use nosql_orm::providers::mongo::MongoProvider;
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
  match db.public_schema_reader().await {
    Ok(true) => ExitCode::SUCCESS,
    Ok(false) => {
      eprintln!("Account is not restricted to public schema reads. Release blocked.");
      ExitCode::FAILURE
    }
    Err(_) => {
      eprintln!("Unable to verify effective Atlas privileges. Release blocked.");
      ExitCode::FAILURE
    }
  }
}
