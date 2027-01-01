//! Linux integration fixture for disposable replica-set transactions.
//! No caller-provided addresses, database names or administrator commands.
use mongodb::{bson::doc, Client};
use std::{env, error::Error, fs, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
  let devices = fs::read_to_string("/proc/net/dev")?;
  if devices
    .lines()
    .skip(2)
    .any(|line| !line.trim_start().starts_with("lo:"))
    || env::var("DISPOSABLE_REPLICA")? != "stockQA"
  {
    return Err("Requires a private network namespace".into());
  }
  let client = Client::with_uri_str(
    "mongodb://127.0.0.1:37019/?directConnection=true&serverSelectionTimeoutMS=2000",
  )
  .await?;
  let admin = client.database("admin");
  let mode = env::args().nth(1).ok_or("Missing mode")?;
  if mode == "init" {
    admin
      .run_command(
        doc! {"replSetInitiate":{"_id":"stockQA","members":[{"_id":0,"host":"127.0.0.1:37019"}]}},
        None,
      )
      .await?;
  }
  for _ in 0..100 {
    let hello = admin.run_command(doc! {"hello":1}, None).await?;
    if hello.get_str("setName") == Ok("stockQA") && hello.get_bool("isWritablePrimary") == Ok(true)
    {
      let db = client.database("stock_trial");
      match mode.as_str() {
        "init" | "ready" => (),
        "reject" | "accept" => {
          // Force the final insert to fail after earlier transaction writes.
          let validator = if mode == "reject" {
            doc! {"_id":{"$exists":false}}
          } else {
            doc! {}
          };
          db.run_command(
            doc! {"collMod":"stock_command_receipts","validator":validator},
            None,
          )
          .await?;
        }
        _ => return Err("Invalid mode".into()),
      }
      return Ok(());
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  Err("No primary".into())
}
