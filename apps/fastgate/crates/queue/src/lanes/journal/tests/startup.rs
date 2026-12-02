use super::*;
use crate::bounded_io::{MonotonicDeadline, stalls};
use std::time::Duration;

#[test]
fn an_error_after_flock_releases_even_a_retained_descriptor_alias() {
    let control = private_tempdir();
    let root = open_parent(control.path()).unwrap();
    let identity = RootIdentity::durable(&root).unwrap();
    let locked = LockedRoot::take(root).unwrap();
    let alias = locked.0.try_clone().unwrap();
    std::fs::write(control.path().join(RECORD), "invalid JSON").unwrap();
    assert!(LaneJournal::load(locked, identity, &lane()).is_err());
    let exclusive = LockedRoot::take(open_parent(control.path()).unwrap()).unwrap();
    assert!(alias.metadata().is_ok());
    drop(exclusive);
}

#[test]
fn stalled_scope_flush_refuses_startup_and_retains_the_lane() {
    let control = private_tempdir();
    let payload = private_tempdir();
    let owner = owner();
    let root = RootIdentity::durable(File::open(control.path()).unwrap()).unwrap();
    let mut pins = LanePins::open(lane(), owner.epoch, control.path(), root).unwrap();
    let generation = pins.begin_write(owner.writer.clone()).unwrap();
    let journal = pins.journal().unwrap();
    let group = payload.path().join("owned-group");
    std::fs::create_dir(&group).unwrap();
    std::fs::write(group.join("cgroup.events"), "populated 1\n").unwrap();
    let scope = RootIdentity::durable(File::open(&group).unwrap()).unwrap();
    let pin = liveness::ScopePin {
        registration: owner.writer.clone(),
        path: group,
        ownership: crate::scope::SliceOwnership::Owned {
            device: scope.device,
            inode: scope.inode,
            invocation: "fixture".into(),
        },
    };
    let (result, resume) = stalls::with(stalls::Point::ScopeFlush, || {
        let cutoff = MonotonicDeadline::after(Duration::from_millis(300)).unwrap();
        crate::lanes::journal::startup::persist_scope(
            journal.clone(),
            generation.clone(),
            pin,
            cutoff,
        )
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        pins.discard_writer(&generation, &owner.writer),
        Err(crate::lanes::PinError::Busy)
    );
    assert!(LockedRoot::take(open_parent(control.path()).unwrap()).is_err());
    resume.release();
    let held = journal.lock().unwrap();
    assert_eq!(
        held.check_scopes(None).unwrap_err().raw_os_error(),
        Some(Errno::BUSY.raw_os_error())
    );
}
