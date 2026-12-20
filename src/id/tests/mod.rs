use super::generator::IdGenerator;
use super::strategy::{AutoIncrementStrategy, IdStrategyKind};

// Two independent generators stand in for two devices: ids minted on one
// must never repeat on the other, or a synced collection would merge rows.
#[tokio::test]
async fn uuid_ids_are_unique_across_devices() {
  let device_a = IdGenerator::with_uuid();
  let device_b = IdGenerator::with_uuid();

  let mut seen = std::collections::HashSet::new();
  for _ in 0..100 {
    assert!(seen.insert(device_a.generate().await.unwrap()));
    assert!(seen.insert(device_b.generate().await.unwrap()));
  }
  assert_eq!(seen.len(), 200);
}

#[tokio::test]
async fn the_default_generator_mints_uuids() {
  let id = IdGenerator::default().generate().await.unwrap();
  assert!(uuid::Uuid::parse_str(&id).is_ok(), "not a uuid: {}", id);
}

// Local collections keep the historic counter, prefix included.
#[tokio::test]
async fn auto_increment_still_works_for_local_collections() {
  let generator = IdGenerator::new(AutoIncrementStrategy::new().with_prefix("local-"));

  assert_eq!(generator.generate().await.unwrap(), "local-1");
  assert_eq!(generator.generate().await.unwrap(), "local-2");
  assert!(generator.is_valid("local-9"));
  assert!(!generator.is_valid("9"));
}

#[tokio::test]
async fn from_name_selects_each_strategy() {
  let uuid = IdGenerator::from_name(" UUID ").unwrap();
  assert!(uuid::Uuid::parse_str(&uuid.generate().await.unwrap()).is_ok());

  let counter = IdGenerator::from_name("auto_increment").unwrap();
  assert_eq!(counter.generate().await.unwrap(), "1");

  let nanoid = IdGenerator::from_name("nanoid").unwrap();
  assert_eq!(nanoid.generate().await.unwrap().len(), 21);
}

#[tokio::test]
async fn from_name_rejects_an_unknown_strategy() {
  let error = match IdGenerator::from_name("snowflake") {
    Ok(_) => panic!("an unknown strategy was accepted"),
    Err(error) => error,
  };
  let message = error.to_string();
  assert!(message.contains("snowflake"));
  assert!(message.contains("uuid"));
  assert!(message.contains("auto_increment"));
}

#[test]
fn kind_names_round_trip() {
  for kind in IdStrategyKind::ALL {
    assert_eq!(IdStrategyKind::from_name(kind.as_str()), Some(kind));
  }
  assert_eq!(IdStrategyKind::from_name("nope"), None);
}
