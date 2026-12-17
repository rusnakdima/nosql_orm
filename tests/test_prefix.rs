// PrefixHolder must compose prefixes in the same deterministic order as
// PrefixConfig::apply, not in HashMap iteration order.

use nosql_orm::schema::{PrefixConfig, PrefixHolder};

#[test]
fn full_table_name_matches_prefix_config_apply() {
  let config = PrefixConfig::new()
    .global_prefix("g_")
    .schema_prefix("s_")
    .env_prefix("e_")
    .tenant_prefix("t_");
  let expected = config.apply("users");

  // Each holder owns a fresh HashMap with its own random seed, so a
  // hash-order implementation disagrees with `apply` almost surely.
  for _ in 0..200 {
    let holder = PrefixHolder::with_config(config.clone());
    assert_eq!(holder.full_table_name("users"), expected);
  }
}

#[test]
fn tenant_prefix_round_trips() {
  let holder = PrefixHolder::with_config(PrefixConfig::new().tenant_prefix("tenant_"));
  assert_eq!(holder.full_table_name("users"), "tenant_users");
  holder.set_tenant(Some("other_"));
  assert_eq!(holder.full_table_name("users"), "other_users");
  holder.set_tenant(None);
  assert_eq!(holder.full_table_name("users"), "users");
}
