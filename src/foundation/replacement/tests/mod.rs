use super::*;

#[test]
fn activates_only_after_writable_handle_closes() -> io::Result<()> {
  let dir = tempfile::tempdir()?;
  let target = dir.path().join("program");
  let backup = dir.path().join("previous");
  fs::write(&target, b"old")?;
  if fs::metadata("/proc/self")?.uid() == 0 {
    assert!(Replacement::begin(&target, b"old").is_err());
    return Ok(());
  }
  let mut replacement = Replacement::begin(&target, b"old")?;
  replacement.append(b"#!/bin/sh\nprintf ready\n")?;
  replacement.activate(
    &backup,
    |_| Ok(()),
    |path| {
      let output = std::process::Command::new(path).output()?;
      assert!(output.status.success());
      assert_eq!(output.stdout, b"ready");
      Ok(())
    },
  )?;
  assert_eq!(fs::read(backup)?, b"old");
  Ok(())
}

#[test]
fn private_replace_cancel_verify_launch_and_rollback() -> io::Result<()> {
  let dir = tempfile::tempdir()?;
  let target = dir.path().join("program");
  let backup = dir.path().join("previous");
  fs::write(&target, b"old")?;
  let begin = || Replacement::begin(&target, b"old");
  if fs::metadata("/proc/self")?.uid() == 0 {
    assert!(begin().is_err());
    return Ok(());
  }
  let mut cancel = begin()?;
  assert!(begin().is_err());
  cancel.append(b"partial")?;
  drop(cancel);
  assert_eq!(fs::read_dir(dir.path())?.count(), 1);
  assert!(begin()?
    .activate(&backup, |_| Err(invalid()), |_| panic!())
    .is_err());
  fs::write(&backup, b"mine")?;
  assert!(begin()?
    .activate(&backup, |_| Ok(()), |_| panic!())
    .is_err());
  assert_eq!(fs::read(&backup)?, b"mine");
  fs::remove_file(&backup)?;
  let verify = |reader: &mut dyn Read| {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    assert_eq!(bytes, b"new");
    Ok(())
  };
  let mut failed = begin()?;
  failed.append(b"new")?;
  assert!(failed
    .activate(&backup, verify, |_| Err(invalid()))
    .is_err());
  assert_eq!(fs::read(&target)?, b"old");
  let mut complete = begin()?;
  complete.append(b"new")?;
  complete.activate(&backup, verify, |path| {
    assert_eq!(fs::read(path)?, b"new");
    Ok(())
  })?;
  assert_eq!(fs::read(&backup)?, b"old");
  assert_eq!(fs::read_dir(dir.path())?.count(), 2);
  Ok(())
}

#[test]
fn cancelled_replacement_releases_lock_before_inherited_handle_closes() -> io::Result<()> {
  if fs::metadata("/proc/self")?.uid() == 0 {
    return Ok(());
  }
  let dir = tempfile::tempdir()?;
  let target = dir.path().join("program");
  fs::write(&target, b"old")?;
  let current = Replacement::begin(&target, b"old")?;
  let inherited = current.original.file.try_clone()?;
  assert!(matches!(
    Replacement::begin(&target, b"old"),
    Err(e) if e.kind() == io::ErrorKind::WouldBlock
  ));
  drop(current);
  let retry = Replacement::begin(&target, b"old")?;
  drop(inherited);
  assert!(matches!(
    Replacement::begin(&target, b"old"),
    Err(e) if e.kind() == io::ErrorKind::WouldBlock
  ));
  drop(retry);
  assert_eq!(fs::read(&target)?, b"old");
  assert_eq!(fs::read_dir(dir.path())?.count(), 1);
  Ok(())
}
