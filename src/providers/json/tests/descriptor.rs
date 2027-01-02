use super::*;

#[test]
fn last_guard_releases_the_lock_even_with_an_inherited_descriptor() {
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let guard = lock_store_root(root).unwrap();
  // A concurrent process launch can hold a duplicate until exec closes it.
  let inherited = REGISTRY.lock().unwrap()[&canonical(root)]
    ._file
    .try_clone()
    .unwrap();
  let other = open_lock_file(root).unwrap();
  assert_eq!(
    try_lock_exclusive(&other).unwrap_err().kind(),
    ErrorKind::WouldBlock
  );
  drop(guard);
  let reopened = lock_store_root(root).expect("last owner has released the store");
  drop(inherited);
  assert_eq!(
    try_lock_exclusive(&other).unwrap_err().kind(),
    ErrorKind::WouldBlock
  );
  drop(reopened);
  try_lock_exclusive(&other).expect("a new writer can claim the released store");
}
