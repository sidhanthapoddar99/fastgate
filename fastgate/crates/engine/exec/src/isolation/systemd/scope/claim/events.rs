//! Waits for the end of a slice. Only the directory's unlink proves retirement: a group can be empty
//! long before systemd removes it.

use crate::isolation::outcome::RetirementError;
use crate::isolation::systemd::cgroup::{self, unlink::Removal};
use crate::isolation::systemd::scope_kills;
use crate::process::owned;
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often [`emptied`] looks.
const LOOK: Duration = Duration::from_millis(20);

pub(super) fn wait_for_unlink(
    pin: &Arc<OwnedFd>,
    deadline: Instant,
    mut removed: impl FnMut() -> bool,
) -> bool {
    if removed() {
        return true;
    }
    let group = Arc::clone(pin);
    let removal = cgroup::within(deadline, move || Ok(Removal::of(&group))).unwrap_or_default();
    // The first look after the watch began catches an unlink before it. The wait is outside the
    // bounded I/O pool so the other runners can still check their own pins.
    while !removed() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        fastgate_base::trace::record_poll_wakeup();
        removal.wait(remaining);
    }
    true
}

/// Whether the slice at `pin` ended although a stop of it `failed`. It can end between the caller's
/// last look and the Stop, and systemd then refuses, because it knows the unit no longer. The
/// refusal does not prove that, so the failure stands while the cgroup is there. A run that is being
/// stopped takes one look and does not wait: it can have several slices to stop, and its launcher kills
/// it after a short grace.
pub(in crate::isolation::systemd::scope) fn ended_meanwhile(
    pin: &Arc<OwnedFd>,
    failed: RetirementError,
    deadline: Instant,
) -> Result<(), RetirementError> {
    let until = failed.follow_until(deadline);
    let removed = || {
        let pin = Arc::clone(pin);
        cgroup::within(until, move || cgroup::unlinked(&pin)).unwrap_or(false)
    };
    let ended = if owned::stopping() {
        removed()
    } else {
        wait_for_unlink(pin, until, removed)
    };
    if ended { Ok(()) } else { Err(failed) }
}

/// Whether the last process has left the slice at `pin` although a stop of it `failed`, as when systemd
/// does not answer. The kernel tells that by itself. The empty slice may be removed later. Processes
/// that were killed can take until `deadline` to go.
pub(in crate::isolation::systemd::scope) fn emptied(
    pin: &Arc<OwnedFd>,
    failed: RetirementError,
    deadline: Instant,
) -> Result<(), RetirementError> {
    loop {
        let group = Arc::clone(pin);
        match cgroup::within(deadline, move || scope_kills::populated_now(&group)) {
            Ok(false) => return Ok(()),
            Ok(true) if Instant::now() < deadline => std::thread::sleep(LOOK),
            Ok(true) => return Err(failed),
            Err(_) => return ended_meanwhile(pin, failed, deadline),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::outcome::RetirementStage;
    use std::fs::File;

    #[test]
    fn a_failed_stop_leaves_a_group_ended_only_when_no_process_is_in_it() {
        for (populated, ended) in [("0", true), ("1", false)] {
            let dir = tempfile::tempdir().expect("group");
            let events = format!("populated {populated}\nfrozen 0\n");
            std::fs::write(dir.path().join("cgroup.events"), events).unwrap();
            let pin = Arc::new(File::open(dir.path()).unwrap().into());
            let failed = RetirementError::new(RetirementStage::StopUnconfirmed, "no answer");
            let deadline = Instant::now() + LOOK * 2;
            assert_eq!(emptied(&pin, failed, deadline).is_ok(), ended);
            assert_eq!(Instant::now() >= deadline, !ended);
        }
    }

    #[test]
    fn the_end_of_an_empty_group_wakes_the_wait() {
        let fastest = (0..10)
            .map(|_| {
                let root = tempfile::tempdir().expect("parent");
                let path = root.path().join("group");
                std::fs::create_dir(&path).unwrap();
                std::fs::write(path.join("cgroup.events"), "populated 0\n").unwrap();
                let pin = Arc::new(File::open(&path).unwrap().into());
                let began = Instant::now();
                let collector = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2));
                    std::fs::remove_dir_all(path).expect("systemd collects the group");
                });
                let deadline = began + Duration::from_secs(10);
                let gone = wait_for_unlink(&pin, deadline, || cgroup::unlinked(&pin).unwrap());
                let took = began.elapsed();
                collector.join().expect("the collector ends");
                assert!(gone);
                took
            })
            .min();
        assert!(fastest < Some(LOOK / 2), "{fastest:?}");
    }

    #[test]
    fn an_empty_group_is_not_an_unlinked_group() {
        let dir = tempfile::tempdir().expect("group");
        std::fs::write(dir.path().join("cgroup.events"), "populated 0\n").unwrap();
        let pin = Arc::new(File::open(dir.path()).unwrap().into());
        let deadline = Instant::now() + LOOK;
        let mut looks = 0;
        assert!(!wait_for_unlink(&pin, deadline, || {
            looks += 1;
            cgroup::unlinked(&pin).unwrap()
        }));
        assert!(Instant::now() >= deadline);
        // Before the watch, after it, and at the deadline.
        assert_eq!(looks, 3);
    }
}
