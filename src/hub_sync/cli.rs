// The forge-sync command line: argument parsing and the human-readable
// report. Kept in the library so both are testable without a MongoDB hub.

use super::selection::{validate_channel, Selection};
use super::sync::{SyncOptions, SyncPlan};
use std::path::PathBuf;

pub const HELP: &str = "\
forge-sync - copy Forge schema documents between two MongoDB hubs

USAGE:
  forge-sync --from <env-file> --to <env-file> --channel <dev|beta|release>
             [--all | --app <bundle-id>] [--dry-run | --apply]

OPTIONS:
  --from <env-file>   hub to read (FORGE_HUB_URI, FORGE_HUB_DATABASE)
  --to <env-file>     hub to write
  --channel <name>    dev, beta or release
  --all               every app in the channel (default)
  --app <bundle-id>   only this app's documents
  --dry-run           print the plan, write nothing (default)
  --apply             perform the copy
  --help, -h          this text

Only schema collections are copied (manifest, models, screens, workflows,
shells, layouts, widgets, content_modules), upserted by _id. User data,
provider configs and commit history are never read or written. Credentials
from the env files are masked in every line this tool prints.
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncArgs {
  pub from: PathBuf,
  pub to: PathBuf,
  pub channel: String,
  pub selection: Selection,
  pub apply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
  Help,
  Sync(SyncArgs),
}

fn next_value<'a>(
  arguments: &mut impl Iterator<Item = &'a String>,
  flag: &str,
) -> Result<String, String> {
  match arguments.next() {
    Some(value) if !value.starts_with("--") && !value.trim().is_empty() => Ok(value.clone()),
    _ => Err(format!("{flag} expects a value")),
  }
}

// Parse the arguments after the program name. Errors are user-facing
// messages, never env values.
pub fn parse_args(args: &[String]) -> Result<Invocation, String> {
  let mut from = None;
  let mut to = None;
  let mut channel = None;
  let mut selection = None;
  let mut mode = None;
  let mut arguments = args.iter();
  while let Some(argument) = arguments.next() {
    match argument.as_str() {
      "--help" | "-h" => return Ok(Invocation::Help),
      "--from" => from = Some(PathBuf::from(next_value(&mut arguments, "--from")?)),
      "--to" => to = Some(PathBuf::from(next_value(&mut arguments, "--to")?)),
      "--channel" => channel = Some(next_value(&mut arguments, "--channel")?),
      "--all" => {
        if selection.is_some() {
          return Err("--all and --app are mutually exclusive".to_string());
        }
        selection = Some(Selection::All);
      }
      "--app" => {
        if selection.is_some() {
          return Err("--all and --app are mutually exclusive".to_string());
        }
        selection = Some(Selection::App(next_value(&mut arguments, "--app")?));
      }
      "--dry-run" => {
        if mode == Some(true) {
          return Err("--dry-run and --apply are mutually exclusive".to_string());
        }
        mode = Some(false);
      }
      "--apply" => {
        if mode == Some(false) {
          return Err("--dry-run and --apply are mutually exclusive".to_string());
        }
        mode = Some(true);
      }
      other => return Err(format!("unknown argument '{other}'")),
    }
  }
  let from = from.ok_or_else(|| "missing --from <env-file>".to_string())?;
  let to = to.ok_or_else(|| "missing --to <env-file>".to_string())?;
  let channel = channel.ok_or_else(|| "missing --channel <dev|beta|release>".to_string())?;
  validate_channel(&channel).map_err(|error| error.to_string())?;
  Ok(Invocation::Sync(SyncArgs {
    from,
    to,
    channel,
    selection: selection.unwrap_or(Selection::All),
    // Dry-run is the default: only an explicit --apply writes.
    apply: mode.unwrap_or(false),
  }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
  DryRun,
  Apply,
}

impl SyncMode {
  pub fn label(self) -> &'static str {
    match self {
      Self::DryRun => "dry-run (no writes)",
      Self::Apply => "apply",
    }
  }
}

// Render the plan for the terminal. `source` and `target` are already-masked
// hub descriptors ("mongodb://host/ (database Schemas)").
pub fn format_report(
  mode: SyncMode,
  source: &str,
  target: &str,
  options: &SyncOptions<'_>,
  plan: &SyncPlan,
) -> String {
  let mut out = String::new();
  out.push_str(&format!("forge-sync: {}\n", mode.label()));
  out.push_str(&format!("  from: {source}\n"));
  out.push_str(&format!("  to:   {target}\n"));
  out.push_str(&format!(
    "  channel: {}, selection: {}\n",
    options.channel,
    options.selection.label()
  ));

  let width = plan
    .collections
    .iter()
    .map(|entry| entry.collection.len())
    .max()
    .unwrap_or(0);
  let verbs = match mode {
    SyncMode::DryRun => ("insert", "update"),
    SyncMode::Apply => ("inserted", "updated"),
  };
  for entry in &plan.collections {
    out.push_str(&format!(
      "  {:<width$}  {} {}  {} {}  {} unchanged\n",
      entry.collection,
      verbs.0,
      entry.insert,
      verbs.1,
      entry.update,
      entry.unchanged,
      width = width
    ));
  }

  let totals = plan.totals();
  match mode {
    SyncMode::DryRun => out.push_str(&format!(
      "  totals: would insert {}, would update {}, unchanged {} ({} documents)\n",
      totals.insert,
      totals.update,
      totals.unchanged,
      plan.documents()
    )),
    SyncMode::Apply => out.push_str(&format!(
      "  totals: inserted {}, updated {}, unchanged {} ({} documents)\n",
      totals.insert,
      totals.update,
      totals.unchanged,
      plan.documents()
    )),
  }
  out
}
