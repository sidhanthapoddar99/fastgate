//! Dispatch and verify retirement through the verified cgroup and its invocation.

use crate::isolation::systemd::cgroup::unlink::{
    MIN_PROBE_WINDOW, Removal, await_unlinked, proved_unlinked,
};
use crate::isolation::systemd::scope::{
    RetirementError, RetirementStage, StopSubmitted, retire_invocation_unless,
};
use fastgate_base::bounded_io;
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a refused or unsent Stop may still race with collection that systemd had already
/// begun. A refusal starts no collection, so waiting out the whole cutoff would only delay the
/// caller.
const COLLECTION_GRACE: Duration = Duration::from_secs(1);

pub(in crate::isolation::systemd::lease) fn pinned(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
) -> Result<(), RetirementError> {
    pinned_unless(group, invocation, deadline, wait, &|| false)
}

/// After a failed manager call, `stopped` ends the wait for collection: an interrupted or
/// cancelled caller returns the unproved result and leaves the charge for recovery.
pub(super) fn pinned_unless(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
    stopped: &dyn Fn() -> bool,
) -> Result<(), RetirementError> {
    pinned_with(
        group,
        invocation,
        deadline,
        wait,
        stopped,
        |invocation, cutoff| retire_invocation_unless(invocation, cutoff, &|| !wait || stopped()),
        unlinked,
    )
}

fn pinned_with(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
    stopped: &dyn Fn() -> bool,
    request: impl FnOnce(&str, Instant) -> Result<StopSubmitted, RetirementError>,
    mut probe: impl FnMut(&Arc<OwnedFd>) -> Result<bool, RetirementError>,
) -> Result<(), RetirementError> {
    let group = Arc::new(group);
    bounded_io::within(Some(deadline), || {
        let first = probe(&group);
        if matches!(first, Ok(true)) {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(first.err().unwrap_or_else(linked));
        }
        let removal = {
            let group = Arc::clone(&group);
            bounded_io::with_deadline(move || Ok(Removal::of(&group))).unwrap_or_default()
        };
        // Leave one bounded reader window after a manager timeout. Short calls share the
        // remaining time proportionally so that Kill and Stop still have time to run.
        let reserved = (remaining / 4).clamp(Duration::from_nanos(1), bounded_io::READ_TIMEOUT);
        let requested = request(invocation, deadline - reserved);
        let failed = requested.is_err();
        let (manager_error, wait_until) = follow_until(requested, deadline);
        // The reads that follow, not only the decision to retry, end at the selected deadline.
        bounded_io::within(Some(wait_until), || {
            verify_unlink(
                manager_error,
                first.err(),
                || probe(&group),
                || {
                    let remaining = || wait_until.saturating_duration_since(Instant::now());
                    if !wait || (failed && stopped()) || remaining() <= MIN_PROBE_WINDOW {
                        return false;
                    }
                    // Half, so there is time for a look after the wait.
                    match failed {
                        // Nothing tells this wait that its caller was interrupted.
                        true => removal.wait_and_look(remaining() / 2),
                        false => removal.wait(remaining() / 2),
                    }
                    !remaining().is_zero()
                },
            )
        })
    })
}

/// A Stop that the manager accepted, or that may have reached it without a confirmed reply, is
/// followed until the cutoff. After a refusal or a request that never left, only a collection
/// already in progress can unlink the pin, so the wait is short.
fn follow_until(
    requested: Result<StopSubmitted, RetirementError>,
    deadline: Instant,
) -> (Option<RetirementError>, Instant) {
    match requested {
        Ok(submitted) => (submitted.kill_error, deadline),
        Err(error) if error.stop_may_be_queued() => (Some(error), deadline),
        Err(error) => (Some(error), deadline.min(Instant::now() + COLLECTION_GRACE)),
    }
}

fn verify_unlink(
    manager_error: Option<RetirementError>,
    read_error: Option<RetirementError>,
    probe: impl FnMut() -> Result<bool, RetirementError>,
    retry: impl FnMut() -> bool,
) -> Result<(), RetirementError> {
    let read_error = match await_unlinked(probe, retry) {
        Ok(true) => return Ok(()),
        Ok(false) => read_error,
        Err(error) => Some(error),
    };
    Err(match manager_error {
        Some(mut error) => {
            if let Some(read) = read_error {
                error.detail = format!("{}. Also {read}", error.detail);
            }
            error
        }
        None => read_error.unwrap_or_else(linked),
    })
}

fn unlinked(group: &Arc<OwnedFd>) -> Result<bool, RetirementError> {
    let group = Arc::clone(group);
    bounded_io::with_deadline(move || proved_unlinked(&group))
        .map_err(|error| RetirementError::new(RetirementStage::UnlinkRead, error.to_string()))
}

fn linked() -> RetirementError {
    RetirementError::new(RetirementStage::UnlinkWait, "the cgroup is still linked")
}

#[cfg(test)]
mod wiring_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::systemd::cgroup::unlink::retry_delay;

    const POLL: Duration = Duration::from_millis(20);
    use std::fs::{self, File};
    use std::path::PathBuf;

    const INVOCATION: &str = "123456789abcdef0123456789abcdef0";

    fn fixture() -> (tempfile::TempDir, PathBuf, OwnedFd) {
        let root = tempfile::tempdir().expect("fixture root");
        let path = root.path().join("owned");
        fs::create_dir(&path).expect("original inode");
        let pin = File::open(&path).expect("pin the original inode").into();
        (root, path, pin)
    }

    #[test]
    fn a_failed_stop_can_prove_the_original_pin_retired_during_collection() {
        let (_root, path, pin) = fixture();
        let deadline = Instant::now() + Duration::from_secs(3);
        let retired = pinned_with(
            pin,
            INVOCATION,
            deadline,
            true,
            &|| false,
            |invocation, cutoff| {
                assert_eq!(invocation, INVOCATION);
                assert!(cutoff < deadline);
                fs::remove_dir(&path).expect("another collector removes the old inode");
                fs::create_dir(&path).expect("a different inode reuses the name");
                Err(RetirementError::new(
                    RetirementStage::Stop,
                    "old invocation gone",
                ))
            },
            unlinked,
        );
        retired.expect("unlink of the original pin proves retirement");
        assert!(path.is_dir(), "the new inode remains linked");
    }

    fn refused_stop() -> RetirementError {
        RetirementError::new(RetirementStage::Stop, "manager refused Stop")
    }

    /// The reads run on the test's own thread, because the shared readers can be busy with other
    /// tests' reads for longer than the shortest deadline here, and this test times the stop alone.
    #[test]
    fn a_refused_stop_keeps_a_linked_pin_and_returns_within_the_grace() {
        for given in [Duration::from_millis(80), Duration::from_secs(60)] {
            let (_root, path, pin) = fixture();
            let began = Instant::now();
            let error = bounded_io::testing::inline(|| {
                pinned_with(
                    pin,
                    INVOCATION,
                    began + given,
                    true,
                    &|| false,
                    |_, _| Err(refused_stop()),
                    unlinked,
                )
            })
            .expect_err("a refused Stop with a linked pin stays unproved");
            assert_eq!(error.stage, RetirementStage::Stop);
            assert!(error.detail.starts_with("manager refused Stop"));
            assert!(
                began.elapsed() < COLLECTION_GRACE * 2,
                "{:?}",
                began.elapsed()
            );
            assert!(path.is_dir());
        }
    }

    fn followed_to_late_unlink(
        interrupted: bool,
        request: impl FnOnce(&str, Instant) -> Result<StopSubmitted, RetirementError>,
    ) {
        let (_root, path, pin) = fixture();
        let began = Instant::now();
        pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
            &|| interrupted,
            request,
            |group| {
                if began.elapsed() > COLLECTION_GRACE + POLL {
                    let _ = fs::remove_dir(&path);
                }
                unlinked(group)
            },
        )
        .expect("a Stop that reached the manager is followed until the cutoff");
        assert!(began.elapsed() > COLLECTION_GRACE);
    }

    #[test]
    fn an_accepted_stop_is_followed_past_the_grace_even_when_interrupted() {
        followed_to_late_unlink(true, |_, _| Ok(StopSubmitted { kill_error: None }));
    }

    /// A look at a fixed pace costs every run most of one step, so the fastest of ten tries tells an
    /// event from a look, whatever else the machine does.
    #[test]
    fn the_end_of_a_stopped_group_wakes_the_wait() {
        let fastest = (0..10)
            .map(|_| {
                let (_root, path, pin) = fixture();
                let mut began = Instant::now();
                let collector = std::cell::RefCell::new(None);
                pinned_with(
                    pin,
                    INVOCATION,
                    began + Duration::from_secs(10),
                    true,
                    &|| false,
                    |_, _| {
                        began = Instant::now();
                        *collector.borrow_mut() = Some(std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(2));
                            fs::remove_dir(path).expect("systemd collects the group");
                        }));
                        Ok(StopSubmitted { kill_error: None })
                    },
                    unlinked,
                )
                .expect("the unlink proves retirement");
                let took = began.elapsed();
                let collector = collector.into_inner().expect("a collector");
                collector.join().expect("the collector ends");
                took
            })
            .min();
        assert!(fastest < Some(POLL / 2), "{fastest:?}");
    }

    fn unconfirmed() -> RetirementError {
        RetirementError::new(RetirementStage::StopUnconfirmed, "Stop reply timed out")
    }

    #[test]
    fn a_lost_stop_reply_is_followed_until_a_late_unlink() {
        followed_to_late_unlink(false, |_, _| Err(unconfirmed()));
    }

    #[test]
    fn an_interrupt_or_cancel_ends_the_wait_after_any_failed_stop() {
        let late = Duration::from_millis(100);
        for (failure, stop_after) in [
            (refused_stop as fn() -> RetirementError, Duration::ZERO),
            (unconfirmed, Duration::ZERO),
            (unconfirmed, late),
        ] {
            let (_root, path, pin) = fixture();
            let began = Instant::now();
            let error = pinned_with(
                pin,
                INVOCATION,
                began + Duration::from_secs(60),
                true,
                &|| began.elapsed() >= stop_after,
                |_, _| Err(failure()),
                unlinked,
            )
            .expect_err("a linked pin stays unproved");
            let elapsed = began.elapsed();
            assert_eq!(error.stage, failure().stage);
            // Both bounds sit well inside the refusal grace and the lost reply's cutoff.
            assert!(
                elapsed >= stop_after && elapsed < COLLECTION_GRACE / 2,
                "{elapsed:?}"
            );
            assert!(path.is_dir());
        }
    }

    #[test]
    fn a_stalled_read_after_a_refused_stop_returns_the_manager_failure_at_the_grace() {
        let (_root, _path, pin) = fixture();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(std::sync::Mutex::new(held));
        let mut probes = 0;
        let began = Instant::now();
        let error = pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
            &|| false,
            |_, _| Err(refused_stop()),
            |_| {
                probes += 1;
                if probes == 1 {
                    return Ok(false);
                }
                let held = Arc::clone(&held);
                bounded_io::with_deadline(move || {
                    let _ = held
                        .lock()
                        .expect("stall")
                        .recv_timeout(Duration::from_secs(10));
                    Ok(false)
                })
                .map_err(|e| RetirementError::new(RetirementStage::UnlinkRead, e.to_string()))
            },
        )
        .expect_err("a stalled read proves nothing");
        let elapsed = began.elapsed();
        drop(release);
        assert_eq!(error.stage, RetirementStage::Stop, "{error}");
        assert!(
            error.detail.starts_with("manager refused Stop. Also"),
            "{error}"
        );
        assert!(elapsed < bounded_io::READ_TIMEOUT, "{elapsed:?}");
        assert!(probes >= 2, "a read ran after the refusal");
    }

    #[test]
    fn a_failed_stop_waits_past_the_first_linked_observation() {
        let (_root, path, pin) = fixture();
        let cutoff = Instant::now() + Duration::from_secs(2);
        let mut count = 0;
        pinned_with(
            pin,
            INVOCATION,
            cutoff,
            true,
            &|| false,
            |_, _| {
                Err(RetirementError::new(
                    RetirementStage::StopUnconfirmed,
                    "Stop lost its reply",
                ))
            },
            |group| {
                count += 1;
                if count == 3 {
                    fs::remove_dir(&path).expect("systemd collects on the next observation");
                }
                unlinked(group)
            },
        )
        .expect("later unlink proves retirement despite the failed Stop");
        assert_eq!(count, 3);
    }

    #[test]
    fn an_unreadable_first_probe_still_dispatches_retirement() {
        let (_root, path, pin) = fixture();
        let cutoff = Instant::now() + Duration::from_secs(2);
        let mut first = true;
        pinned_with(
            pin,
            INVOCATION,
            cutoff,
            true,
            &|| false,
            |invocation, end| {
                assert_eq!(invocation, INVOCATION);
                assert!(end < cutoff);
                fs::remove_dir(&path).expect("the manager removed the original cgroup");
                Ok(StopSubmitted { kill_error: None })
            },
            |group| {
                if std::mem::take(&mut first) {
                    Err(RetirementError::new(
                        RetirementStage::UnlinkRead,
                        "reader timed out",
                    ))
                } else {
                    unlinked(group)
                }
            },
        )
        .expect("the verified request ran and subsequent unlink was proved");
    }

    #[test]
    fn a_lost_manager_reply_leaves_time_to_read_the_unlinked_pin() {
        let (_root, path, pin) = fixture();
        let cutoff = Instant::now() + Duration::from_millis(800);
        pinned_with(
            pin,
            INVOCATION,
            cutoff,
            true,
            &|| false,
            |_, manager_end| {
                fs::remove_dir(path).expect("the Stop took effect");
                std::thread::sleep(manager_end.saturating_duration_since(Instant::now()));
                Err(RetirementError::new(
                    RetirementStage::StopUnconfirmed,
                    "Stop reply timed out",
                ))
            },
            unlinked,
        )
        .expect("unlink is readable after the manager spent its whole share");
    }

    #[test]
    fn the_final_partial_interval_can_observe_collection() {
        let (_root, path, pin) = fixture();
        let group = Arc::new(pin);
        let mut remaining = POLL / 2;
        let mut attempts = 0;
        verify_unlink(
            Some(RetirementError::new(
                RetirementStage::StopUnconfirmed,
                "Stop reply timed out",
            )),
            None,
            || {
                attempts += 1;
                unlinked(&group)
            },
            || {
                let Some(delay) = retry_delay(remaining, POLL) else {
                    return false;
                };
                assert!(
                    delay < remaining,
                    "the retry leaves time for a bounded read"
                );
                remaining -= delay;
                fs::remove_dir(&path).expect("systemd collects in the last partial interval");
                true
            },
        )
        .expect("the partial-interval probe proves unlink");
        assert_eq!(attempts, 2);
    }
}
