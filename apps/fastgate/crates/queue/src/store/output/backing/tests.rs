use super::super::Removal;
use super::*;
use crate::model::{Class, Priority};
use std::num::NonZeroU64;

fn allocation(root: &Path) -> (Allocation, OwnedFd) {
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let who = Who {
        project: "fixture".into(),
        worktree: checkout,
        target: "prepare".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        pid: 0,
        pid_start: 0,
        boot_id: None,
    };
    let registration = Registration {
        run: crate::RunId::new("prepare").unwrap(),
        seq: 1,
        ledger_root: None,
    };
    prepare(
        &OutputCap::Disk {
            bytes: NonZeroU64::MIN,
            backing: root.into(),
        },
        &registration,
        &who,
    )
    .unwrap()
}

fn root_fixture() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap()
}

#[test]
fn neither_empty_nor_populated_collisions_are_adopted() {
    for populated in [false, true] {
        let backing = root_fixture();
        let (funded, parent) = allocation(backing.path());
        let foreign = funded.path();
        std::fs::create_dir(&foreign).unwrap();
        if populated {
            std::fs::write(foreign.join("keep"), b"foreign").unwrap();
        }
        assert!(matches!(
            create(&funded, &parent).unwrap(),
            Created::Foreign
        ));
        // A coordinator that crashed before learning the syscall result cannot adopt it either.
        let boot = crate::store::boot_id().unwrap();
        assert!(remove(&funded.producer.run, boot, &funded, Removal::Unbound).is_err());
        assert!(foreign.is_dir());
        assert_eq!(foreign.join("keep").exists(), populated);
    }
}

#[test]
fn a_renamed_bound_output_cannot_release_its_debit() {
    let backing = root_fixture();
    let (funded, parent) = allocation(backing.path());
    let path = funded.path();
    let Created::Bound(_, root) = create(&funded, &parent).unwrap() else {
        panic!("fresh output")
    };
    std::fs::write(path.join("bytes"), b"still charged").unwrap();
    let moved = path.with_extension("moved");
    std::fs::rename(&path, &moved).unwrap();
    let boot = crate::store::boot_id().unwrap();
    assert!(quarantine(&funded.producer.run, boot, &funded, root).is_err());
    assert_eq!(
        std::fs::read(moved.join("bytes")).unwrap(),
        b"still charged"
    );
}

#[test]
fn verified_unlink_flushes_the_pinned_parent() {
    let backing = root_fixture();
    let (funded, parent) = allocation(backing.path());
    let Created::Bound(_, root) = create(&funded, &parent).unwrap() else {
        panic!("fresh output")
    };
    let boot = crate::store::boot_id().unwrap();
    let run = &funded.producer.run;
    quarantine(run, boot, &funded, root).unwrap();
    let mut synced = false;
    remove_with(
        run,
        boot,
        &funded,
        Removal::Clearing(root),
        |parent, path| {
            assert_eq!(RootIdentity::durable(parent).unwrap(), funded.parent_id);
            assert!(!funded.clearing().exists());
            synced = true;
            sync_parent(parent, path)
        },
    )
    .unwrap();
    assert!(synced);
}

#[test]
fn a_replaced_root_after_mkdir_is_refused_and_preserved() {
    let backing = root_fixture();
    let (funded, parent) = allocation(backing.path());
    let path = funded.path();
    let moved = path.with_extension("original");
    let fault = create_with(&funded, &parent, || {
        std::fs::rename(&path, &moved).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::write(path.join("keep"), b"foreign").unwrap();
    });
    assert!(fault.is_err());
    let boot = crate::store::boot_id().unwrap();
    assert!(remove(&funded.producer.run, boot, &funded, Removal::Unbound).is_err());
    assert_eq!(std::fs::read(path.join("keep")).unwrap(), b"foreign");
    assert!(moved.is_dir());
}

#[test]
fn missing_quarantine_is_not_removal_proof() {
    let backing = root_fixture();
    let (funded, parent) = allocation(backing.path());
    let Created::Bound(_, root) = create(&funded, &parent).unwrap() else {
        panic!("fresh output")
    };
    let boot = crate::store::boot_id().unwrap();
    let run = &funded.producer.run;
    std::fs::write(funded.path().join("keep"), b"still charged").unwrap();
    quarantine(run, boot, &funded, root).unwrap();
    let moved = funded.clearing().with_extension("moved");
    std::fs::rename(funded.clearing(), &moved).unwrap();
    let result = remove(run, boot, &funded, Removal::Clearing(root));
    assert!(result.unwrap_err().cause.contains("stays charged"));
    assert_eq!(std::fs::read(moved.join("keep")).unwrap(), b"still charged");
}
