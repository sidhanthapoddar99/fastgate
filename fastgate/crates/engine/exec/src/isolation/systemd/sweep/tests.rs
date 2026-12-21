use super::*;
use crate::isolation::systemd::cgroup::manager;
use crate::isolation::systemd::lease::testing::{bind_live, populated, start_payload};
use crate::isolation::systemd::lease::{MemoryHigh, Slice};
use std::process::Child;
use std::time::Duration;

#[test]
fn a_kernel_from_5_14_on_kills_through_cgroup_kill() {
    for (release, kill) in [
        ("5.14.0", Kill::CgroupKill),
        ("5.14", Kill::CgroupKill),
        ("6.8.0-49-generic", Kill::CgroupKill),
        ("7.3.0-11-generic\n", Kill::CgroupKill),
        ("10.0", Kill::CgroupKill),
        ("5.13.19", Kill::PidfdLoop),
        ("4.19.0-27-amd64", Kill::PidfdLoop),
        ("5", Kill::PidfdLoop),
        ("", Kill::PidfdLoop),
        ("unknown", Kill::PidfdLoop),
    ] {
        assert_eq!(Kill::for_release(release), kill, "{release:?}");
    }
}

#[test]
fn a_slice_without_a_verified_creation_record_is_never_swept() {
    let root = tempfile::tempdir().expect("fixture");
    let dir = root.path().join("app-fastgate_unverified.slice");
    std::fs::create_dir(&dir).expect("a folder of the slice's name");
    for ownership in [
        SliceOwnership::Unverified,
        SliceOwnership::claim("unverified+1.ack"),
        SliceOwnership::submitting("unverified+1.ack"),
        SliceOwnership::Created {
            claim: "fast-gate launch unverified+1.ack".into(),
        },
    ] {
        for kill in [Kill::CgroupKill, Kill::PidfdLoop] {
            let refused = slice_with(&dir, &ownership, kill).expect_err("a name is no permission");
            assert!(refused.contains("no verified creation record"), "{refused}");
        }
    }
    assert!(
        !dir.join("cgroup.kill").exists(),
        "nothing was written to the folder"
    );
}

#[test]
fn a_slice_that_is_gone_held_nothing() {
    let root = tempfile::tempdir().expect("fixture");
    let dir = root.path().join("app-fastgate_gone.slice");
    std::fs::create_dir(&dir).expect("the slice's cgroup");
    let stat = rustix::fs::stat(&dir).expect("its identity");
    let owned = SliceOwnership::Owned {
        device: stat.st_dev,
        inode: stat.st_ino,
        invocation: "0123456789abcdef0123456789abcdef".into(),
    };
    std::fs::remove_dir(&dir).expect("collected");
    for kill in [Kill::CgroupKill, Kill::PidfdLoop] {
        assert_eq!(
            slice_with(&dir, &owned, kill),
            Ok(Swept::Gone(Proof::Kernel))
        );
    }
}

#[test]
fn a_cgroup_of_the_slices_name_that_is_not_the_one_made_is_refused() {
    let root = tempfile::tempdir().expect("fixture");
    let dir = root.path().join("app-fastgate_successor.slice");
    std::fs::create_dir(&dir).expect("the slice's cgroup");
    let stat = rustix::fs::stat(&dir).expect("its identity");
    let owned = SliceOwnership::Owned {
        device: stat.st_dev,
        inode: stat.st_ino,
        invocation: "0123456789abcdef0123456789abcdef".into(),
    };
    // Keep the old folder allocated, so the new one cannot reuse its inode.
    std::fs::rename(&dir, root.path().join("kept")).expect("move it aside");
    std::fs::create_dir(&dir).expect("a successor of the same name");
    for kill in [Kill::CgroupKill, Kill::PidfdLoop] {
        let refused = slice_with(&dir, &owned, kill).expect_err("another cgroup");
        assert!(
            refused.contains("no longer belongs to this run"),
            "{refused}"
        );
    }
    assert!(!dir.join("cgroup.kill").exists());
}

/// Why a real lease slice cannot be made on this host, so the real tests are skipped with the
/// reason printed.
fn no_manager() -> Option<String> {
    match manager::state() {
        Ok(true) => None,
        Ok(false) => Some("no user manager here can make units".into()),
        Err(why) => Some(format!("the user manager could not be checked: {why}")),
    }
}

/// A lease slice made as the launcher makes it, with its verified ownership and one sleeping
/// payload in its scope.
fn owned_slice(run: &str) -> (Slice, SliceOwnership, Child) {
    let run = fastgate_base::RunId::new(&format!("{run}-{}", std::process::id())).expect("run");
    let slice = Slice::for_run(&run);
    let created = slice
        .create_held(None, run.as_str(), 256 << 20, 100, MemoryHigh::Gate)
        .expect("the lease's slice");
    let owned = bind_live(&slice, &created);
    let payload = start_payload(&slice);
    (slice, owned, payload)
}

/// A `sleep` outside every slice this test makes.
fn bystander() -> Child {
    fastgate_base::reaper::spawn(std::process::Command::new("sleep").arg("30")).expect("sleep")
}

fn ends(child: &mut Child) -> bool {
    crate::isolation::poll::wait(Duration::from_secs(30), || {
        child.try_wait().is_ok_and(|status| status.is_some())
    })
}

/// Retires the slice the way the queue's clean-up does: a slice the manager has already let go
/// may still be linked for a moment, so the stop is asked again until it settles.
fn retire(slice: &Slice, owned: &SliceOwnership) {
    let mut last = None;
    let settled = crate::isolation::poll::wait(Duration::from_secs(10), || {
        let stopped = slice.stop_owned(owned, false);
        let ok = stopped.is_ok();
        last = Some(stopped);
        ok
    });
    assert!(settled, "retire the slice: {last:?}");
}

fn swept_by(kill: Kill, run: &str) {
    if let Some(why) = no_manager() {
        eprintln!("{run}: skipped: {why}");
        return;
    }
    let (slice, owned, mut payload) = owned_slice(run);
    let mut outside = bystander();
    let dir = slice.dir();
    assert_eq!(populated(&dir), Some(true));
    assert_eq!(slice_with(&dir, &owned, kill), Ok(Swept::Sent));
    assert!(ends(&mut payload), "{kill:?} ends the slice's payload");
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(30), || populated(&dir) == Some(false)),
        "{kill:?} empties the slice"
    );
    assert_eq!(
        outside.try_wait().expect("asked"),
        None,
        "{kill:?} reaches no process outside the slice"
    );
    let _ = outside.kill();
    let _ = outside.wait();
    retire(&slice, &owned);
    assert_eq!(
        slice_with(&dir, &owned, kill),
        Ok(Swept::Gone(Proof::Kernel)),
        "a retired slice is gone"
    );
}

#[test]
fn an_owned_slice_is_swept_through_cgroup_kill_and_nothing_outside_it_is() {
    swept_by(Kill::CgroupKill, "sweep-kill");
}

#[test]
fn an_owned_slice_is_swept_through_the_pidfd_loop_and_nothing_outside_it_is() {
    swept_by(Kill::PidfdLoop, "sweep-loop");
}

#[test]
fn two_racing_sweepers_end_the_slice_once() {
    if let Some(why) = no_manager() {
        eprintln!("two_racing_sweepers_end_the_slice_once: skipped: {why}");
        return;
    }
    let (slice, owned, mut payload) = owned_slice("sweep-race");
    let mut outside = bystander();
    let dir = slice.dir();
    let sweepers = [Kill::CgroupKill, Kill::PidfdLoop].map(|kill| {
        let (dir, owned) = (dir.clone(), owned.clone());
        std::thread::spawn(move || slice_with(&dir, &owned, kill))
    });
    for sweeper in sweepers {
        let swept = sweeper.join().expect("a sweeper");
        assert!(
            matches!(swept, Ok(Swept::Sent | Swept::Gone(Proof::Kernel))),
            "{swept:?}"
        );
    }
    assert!(ends(&mut payload), "the payload ended");
    assert_eq!(outside.try_wait().expect("asked"), None);
    let _ = outside.kill();
    let _ = outside.wait();
    retire(&slice, &owned);
}
