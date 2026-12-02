use super::*;
use crate::builds::tree::with_foreign_owner;

#[test]
fn whole_sweeps_respect_bare_rustc_locks_with_no_cargo_lock_held() {
    let f = Fixture::new();
    let working = f.krate.join("s-c-3-working");
    fs::create_dir(&working).unwrap();
    File::create(f.krate.join("s-c-3.lock")).unwrap();
    for (name, mode) in [
        ("s-b-2.lock", FlockOperation::NonBlockingLockShared),
        ("s-c-3.lock", FlockOperation::NonBlockingLockExclusive),
    ] {
        let lock = File::open(f.krate.join(name)).unwrap();
        flock(&lock, mode).unwrap();
        let manual = f.sweep(true, true);
        let automatic = pressure::sweep(f.temp.path(), &f.goals(), &|_| Ok(0));
        for report in [manual, automatic] {
            assert_eq!((report.candidates, report.removed), (0, 0));
            assert_eq!(report.skipped[0].path, f.profile);
            assert!(report.skipped[0].reason.contains("busy"));
        }
        assert!(working.is_dir() && f.krate.join(CURRENT).is_dir());
    }
    assert_eq!(f.sweep(true, true).removed, 1);
}

#[test]
fn whole_sweeps_refuse_working_directories_without_their_lock() {
    let f = Fixture::new();
    let working = f.krate.join("s-c-3-working");
    fs::create_dir(&working).unwrap();
    let manual = f.sweep(true, true);
    let automatic = pressure::sweep(f.temp.path(), &f.goals(), &|_| Ok(0));
    for report in [manual, automatic] {
        assert_eq!(report.removed, 0);
        assert!(report.skipped[0].reason.contains("s-c-3-working"));
        assert!(report.skipped[0].reason.contains("no matching"));
    }
    assert!(working.is_dir() && f.krate.join(OLD).is_dir());
}

#[test]
fn manual_sweeps_name_foreign_owned_entries_and_leave_them_in_place() {
    let f = Fixture::new();
    for path in [
        f.root.clone(),
        f.root.join("CACHEDIR.TAG"),
        f.profile.clone(),
        f.profile.join(".cargo-build-lock"),
        f.profile.join(".fingerprint"),
        f.profile.join(INCREMENTAL),
        f.krate.clone(),
        f.krate.join("s-a-1.lock"),
        f.krate.join(OLD).join("work-products.bin"),
    ] {
        with_foreign_owner(&path, || {
            for mode in [false, true] {
                let report = f.sweep(true, mode);
                assert_eq!(report.removed, 0, "{path:?}");
                assert!(report.skipped[0].reason.contains("owned by UID"));
                assert!(
                    report.skipped[0]
                        .reason
                        .contains(path.file_name().unwrap().to_str().unwrap())
                );
                assert!(path.exists() && f.krate.join(OLD).is_dir());
            }
        });
    }
}

#[test]
fn automatic_sweep_leaves_the_profile_intact_when_a_payload_has_a_foreign_owner() {
    let f = Fixture::new();
    let payload = f.krate.join(OLD).join("work-products.bin");
    with_foreign_owner(&payload, || {
        let report = pressure::sweep(f.temp.path(), &f.goals(), &|_| Ok(0));
        assert_eq!(report.removed, 0);
        assert!(report.skipped[0].reason.contains(payload.to_str().unwrap()));
        assert!(f.krate.join(CURRENT).is_dir() && payload.is_file());
    });
}

#[test]
fn an_entry_added_after_the_deletion_plan_is_never_removed() {
    let f = Fixture::new();
    let parent = files::root(&f.profile).unwrap();
    let name = OsStr::new(INCREMENTAL);
    let path = f.profile.join(name);
    let incremental = files::open_dir(&parent, name).unwrap();
    let plan = Removal::plan(&incremental, &path).unwrap();
    let _locks = sessions::lock_all(&incremental, &path, &plan).unwrap();
    let lock = File::create(f.krate.join("s-c-3.lock")).unwrap();
    flock(&lock, FlockOperation::NonBlockingLockExclusive).unwrap();
    let working = f.krate.join("s-c-3-working");
    fs::create_dir(&working).unwrap();
    assert!(plan.remove(&parent, name, &path).is_err());
    assert!(working.is_dir() && f.krate.join("s-c-3.lock").is_file());
}

#[test]
fn replacing_a_session_lock_after_inventory_invalidates_the_plan() {
    let f = Fixture::new();
    let path = f.profile.join(INCREMENTAL);
    let incremental = files::root(&path).unwrap();
    let plan = Removal::plan(&incremental, &path).unwrap();
    let lock = f.krate.join("s-b-2.lock");
    fs::rename(&lock, f.temp.path().join("original-lock")).unwrap();
    File::create(&lock).unwrap();
    let result = sessions::lock_all(&incremental, &path, &plan);
    assert_eq!(
        result.unwrap_err().raw_os_error(),
        Some(rustix::io::Errno::STALE.raw_os_error())
    );
    assert!(lock.is_file() && f.krate.join(CURRENT).is_dir());
}

#[test]
fn a_file_that_becomes_foreign_after_inventory_is_never_unlinked() {
    let f = Fixture::new();
    let parent = files::root(&f.krate).unwrap();
    let name = OsStr::new(OLD);
    let path = f.krate.join(name);
    let old = files::open_dir(&parent, name).unwrap();
    let plan = Removal::plan(&old, &path).unwrap();
    let payload = path.join("dep-graph.bin");
    with_foreign_owner(&payload, || {
        let error = plan.remove(&parent, name, &path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains(payload.to_str().unwrap()));
    });
    assert!(payload.is_file());
}

#[test]
fn another_waiter_in_the_same_queue_cannot_sweep_while_the_lock_is_held() {
    let f = Fixture::new();
    let state = crate::builds::fixture_tmpfs();
    let queue = state.path().join("queue");
    let first = crate::Store::at(&queue).unwrap();
    let second = crate::Store::at(&queue).unwrap();
    let lock = pressure::try_lock(&first).unwrap();
    let id = crate::RunId::new("second-sweep").unwrap();
    pressure(&second, &id, f.temp.path(), &f.goals());
    assert!(f.krate.join(CURRENT).is_dir());
    assert!(Receipt::read(&second).unwrap().is_none());
    drop(lock);
    pressure(&second, &id, f.temp.path(), &f.goals());
    assert!(!f.profile.join(INCREMENTAL).exists());
    assert_eq!(Receipt::read(&second).unwrap().unwrap().removed, 1);
}
