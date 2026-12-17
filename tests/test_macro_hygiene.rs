// The exported macros name everything through `$crate`: this file imports
// neither `Filter` nor `serde_json`, so a macro that expands to unqualified
// names fails to compile.

use nosql_orm::{filter, filters};

#[test]
fn filter_macro_needs_no_imports() {
  let f = filter!("name", eq, "Alice");
  assert!(matches!(f, nosql_orm::query::Filter::Eq(field, _) if field == "name"));
}

#[test]
fn filters_macro_needs_no_imports() {
  let f = filters!("name", eq, "Alice", "age", gt, 18);
  match f {
    nosql_orm::query::Filter::And(parts) => assert_eq!(parts.len(), 2),
    other => panic!("expected And, got {other:?}"),
  }
}
