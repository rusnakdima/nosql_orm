// forge-sync: copy Forge schema documents between two hub MongoDB databases.
//
//   forge-sync --from <env-file> --to <env-file> --channel <dev|beta|release>
//              [--all | --app <bundle-id>] [--dry-run | --apply]
//
// The env files are KEY=VALUE files naming FORGE_HUB_URI (and usually
// FORGE_HUB_DATABASE). Only schema collections are copied, upserted by _id;
// user data, provider configs and commit history are never read or written.
// Dry-run is the default: --apply is the only mode that writes. Credentials
// are masked in every line this program prints.
//
// All behavior lives in `nosql_orm::hub_sync`; this file is the thin main.

use nosql_orm::hub_sync::{
  self, format_report, parse_args, HubEnv, Invocation, SyncArgs, SyncMode, SyncOptions,
};
use nosql_orm::providers::mongo::MongoProvider;

#[tokio::main]
async fn main() {
  let args: Vec<String> = std::env::args().skip(1).collect();
  match parse_args(&args) {
    Ok(Invocation::Help) => print!("{}", hub_sync::HELP),
    Ok(Invocation::Sync(args)) => {
      if let Err(message) = run(args).await {
        eprintln!("forge-sync: {message}");
        std::process::exit(1);
      }
    }
    Err(message) => {
      eprintln!("forge-sync: {message}");
      eprintln!();
      eprint!("{}", hub_sync::HELP);
      std::process::exit(2);
    }
  }
}

async fn run(args: SyncArgs) -> Result<(), String> {
  let source = HubEnv::read(&args.from)
    .map_err(|error| format!("source env '{}': {error}", args.from.display()))?;
  let target = HubEnv::read(&args.to)
    .map_err(|error| format!("target env '{}': {error}", args.to.display()))?;
  if source.uri() == target.uri() && source.database() == target.database() {
    return Err("source and target are the same hub database".to_string());
  }

  let source_label = format!(
    "{} -> {} (database {})",
    args.from.display(),
    source.masked_uri(),
    source.database()
  );
  let target_label = format!(
    "{} -> {} (database {})",
    args.to.display(),
    target.masked_uri(),
    target.database()
  );

  // Driver errors may echo the connection string: scrub this hub's
  // credentials out of every message before it is printed.
  let source_provider = MongoProvider::connect(source.uri(), source.database())
    .await
    .map_err(|error| {
      source.mask_text(&format!(
        "cannot connect to source hub {}: {error}",
        source.masked_uri()
      ))
    })?;
  let target_provider = MongoProvider::connect(target.uri(), target.database())
    .await
    .map_err(|error| {
      target.mask_text(&format!(
        "cannot connect to target hub {}: {error}",
        target.masked_uri()
      ))
    })?;

  let options = SyncOptions::new(&args.channel, &args.selection);
  let mode = if args.apply {
    SyncMode::Apply
  } else {
    SyncMode::DryRun
  };
  let plan = if args.apply {
    hub_sync::apply(&source_provider, &target_provider, &options).await
  } else {
    hub_sync::plan(&source_provider, &target_provider, &options).await
  }
  .map_err(|error| {
    format!(
      "{} / {}: {error}",
      source.masked_uri(),
      target.masked_uri()
    )
  })?;

  print!(
    "{}",
    format_report(mode, &source_label, &target_label, &options, &plan)
  );
  Ok(())
}
