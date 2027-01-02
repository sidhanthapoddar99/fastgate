use super::restore::save;
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicU64;

fn fixture() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, PathBuf) {
    let disk = tempfile::tempdir().unwrap();
    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    let package = disk.path().join("debug/build/app");
    let hash = "1234567890abcdef";
    let out = package.join(hash).join("out");
    let ram = memory.path().join(format!("link-{hash}"));
    fs::create_dir_all(&out).unwrap();
    fs::write(disk.path().join("debug/.cargo-build-lock"), "").unwrap();
    fs::DirBuilder::new().mode(0o700).create(&ram).unwrap();
    fs::write(ram.join("app"), "built").unwrap();
    fs::set_permissions(ram.join("app"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(ram.join("app"), out.join("app")).unwrap();
    (disk, memory, package, ram)
}

#[test]
fn saving_obeys_cargo_locks_and_keeps_the_program_at_its_original_time() {
    let (disk, _memory, package, ram) = fixture();
    let path = package.join("1234567890abcdef/out/app");
    let before = path.metadata().unwrap().modified().unwrap();
    let written = AtomicU64::new(0);
    let stage = || save(&ram, &package, &written).unwrap();
    let lock = File::open(disk.path().join("debug/.cargo-build-lock")).unwrap();
    // What a process that another test starts has until its exec. Closing `lock` alone isn't enough.
    let _copy = lock.try_clone().unwrap();
    lock.try_lock().unwrap();
    assert!(stage()().is_err());
    assert!(path.is_symlink());
    lock.unlock().unwrap();
    let publish = stage();
    assert_eq!(fs::read(&path).unwrap(), b"built");
    publish().unwrap();
    assert!(!path.is_symlink());
    assert_eq!(fs::read(&path).unwrap(), b"built");
    let meta = path.metadata().unwrap();
    assert_eq!(meta.modified().unwrap(), before);
    assert_eq!(meta.mode() & 0o777, 0o700);
    assert_eq!(written.into_inner(), 10);
}

#[test]
fn the_current_disk_build_wins_even_when_a_copy_was_staged() {
    let (_disk, _memory, package, ram) = fixture();
    let path = package.join("1234567890abcdef/out/app");
    let written = AtomicU64::new(0);
    let publish = save(&ram, &package, &written).unwrap();
    fs::remove_file(&path).unwrap();
    fs::write(&path, "new").unwrap();
    publish().unwrap();
    save(&ram, &package, &written).unwrap()().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(written.into_inner(), 5);
}

#[test]
fn an_output_that_outgrows_its_reservation_finishes_on_disk() {
    let (_disk, _memory, package, ram) = fixture();
    let disk = package.join("1234567890abcdef/out/app");
    let link = Link {
        _pin: File::open(&ram).unwrap(),
        stage: temporary(&ram).unwrap(),
        disk: disk.clone(),
        visible: ram.join("app"),
        index: 0,
        available: 1,
        metadata: std::cell::Cell::new(false),
    };
    fs::write(link.staged(), "larger output").unwrap();
    link.publish().unwrap();
    assert!(!disk.is_symlink());
    assert_eq!(fs::read(&disk).unwrap(), b"larger output");
    assert_eq!(fs::read(ram.join("app")).unwrap(), b"built");
}

#[test]
fn a_rejected_link_does_not_lose_a_finished_build() {
    let (_disk, _memory, package, ram) = fixture();
    let disk = package.join("1234567890abcdef/out/app");
    let link = Link {
        _pin: File::open(&ram).unwrap(),
        stage: temporary(&ram).unwrap(),
        disk: disk.clone(),
        visible: PathBuf::from("x".repeat(8192)),
        index: 0,
        available: u64::MAX,
        metadata: std::cell::Cell::new(false),
    };
    fs::write(link.staged(), "new output").unwrap();
    link.publish().unwrap();
    assert!(!disk.is_symlink());
    assert_eq!(fs::read(&disk).unwrap(), b"new output");
}

#[test]
fn a_root_archive_that_cargo_hard_linked_is_saved_once_under_both_names() {
    let (disk, _memory, package, ram) = fixture();
    let out = package.join("1234567890abcdef/out");
    let name = "libapp-1234567890abcdef.rlib";
    fs::rename(ram.join("app"), ram.join(name)).unwrap();
    fs::remove_file(out.join("app")).unwrap();
    symlink(ram.join(name), out.join(name)).unwrap();
    let root = disk.path().join("debug/libapp.rlib");
    fs::hard_link(out.join(name), &root).unwrap();
    let written = AtomicU64::new(0);
    save(&ram, &package, &written).unwrap()().unwrap();
    fs::remove_dir_all(ram).unwrap();
    assert_eq!(fs::read(&root).unwrap(), b"built");
    assert_eq!(
        root.metadata().unwrap().ino(),
        out.join(name).metadata().unwrap().ino()
    );
    assert_eq!(written.into_inner(), 5);
}
