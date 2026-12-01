//! Dispatch and verify retirement through the verified cgroup and its invocation.

use crate::bounded_io;
use fast_gate_process::cgroup::unlink::{await_unlinked, read_unlinked, retry_before};
use fast_gate_process::process::scope::{
    RetirementError, RetirementStage, StopSubmitted, retire_invocation_unless,
};
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// How long a refused or unsent Stop may still race with collection that systemd had already
/// begun. A refusal starts no collection, so waiting out the whole cutoff would only delay the
/// caller.
const COLLECTION_GRACE: Duration = Duration::from_secs(1);

pub(super) fn pinned(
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
                    wait && !(failed && stopped())
                        && retry_before(
                            || wait_until.saturating_duration_since(Instant::now()),
                            POLL,
                        )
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
    bounded_io::with_deadline(move || read_unlinked(&group))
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
    use fast_gate_process::cgroup::unlink::retry_delay;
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

    #[test]
    fn a_failed_stop_keeps_the_error_when_the_original_pin_remains_linked() {
        let (_root, path, pin) = fixture();
        // This fixture checks the refusal after dispatch. A busy bounded reader can
        // otherwise spend the entire budget before the mock manager is called.
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = pinned_with(
            pin,
            INVOCATION,
            deadline,
            true,
            &|| false,
            |_, _| {
                Err(RetirementError::new(
                    RetirementStage::Stop,
                    "manager refused Stop",
                ))
            },
            unlinked,
        )
        .expect_err("a linked original inode is not retired");
        assert_eq!(error.stage, RetirementStage::Stop);
        assert!(error.detail.starts_with("manager refused Stop"));
        assert!(path.is_dir());
    }

    #[test]
    fn a_refused_stop_returns_within_the_collection_grace() {
        let (_root, path, pin) = fixture();
        let began = Instant::now();
        let error = pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(60),
            true,
            &|| false,
            |_, _| {
                Err(RetirementError::new(
                    RetirementStage::Stop,
                    "manager refused Stop",
                ))
            },
            unlinked,
        )
        .expect_err("a refused Stop with a linked pin stays unproved");
        assert_eq!(error.stage, RetirementStage::Stop);
        assert!(
            began.elapsed() < COLLECTION_GRACE * 2,
            "{:?}",
            began.elapsed()
        );
        assert!(path.is_dir());
    }

    #[test]
    fn an_accepted_stop_is_followed_past_the_grace_even_when_interrupted() {
        let (_root, path, pin) = fixture();
        let began = Instant::now();
        pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
            &|| true,
            |_, _| Ok(StopSubmitted { kill_error: None }),
            |group| {
                if began.elapsed() > COLLECTION_GRACE + POLL {
                    let _ = fs::remove_dir(&path);
                }
                unlinked(group)
            },
        )
        .expect("an accepted Stop is followed until the cutoff");
        assert!(began.elapsed() > COLLECTION_GRACE);
    }

    fn unconfirmed() -> RetirementError {
        RetirementError::new(RetirementStage::StopUnconfirmed, "Stop reply timed out")
    }

    #[test]
    fn a_lost_stop_reply_is_followed_until_a_late_unlink() {
        let (_root, path, pin) = fixture();
        let began = Instant::now();
        pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
            &|| false,
            |_, _| Err(unconfirmed()),
            |group| {
                if began.elapsed() > COLLECTION_GRACE + POLL {
                    let _ = fs::remove_dir(&path);
                }
                unlinked(group)
            },
        )
        .expect("a Stop that may be queued is followed until the cutoff");
        assert!(began.elapsed() > COLLECTION_GRACE);
    }

    #[test]
    fn a_stop_whose_accepted_reply_failed_to_print_is_followed_past_the_grace() {
        use std::os::unix::process::ExitStatusExt;

        let (_root, path, pin) = fixture();
        let began = Instant::now();
        pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
            &|| false,
            |_, _| {
                let printed =
                    b"Failed to dump DBus message to JSON object: Cannot allocate memory\n";
                fast_gate_process::process::scope::stop_outcome(Ok((
                    std::process::ExitStatus::from_raw(1 << 8),
                    printed.to_vec(),
                )))
                .map(|()| StopSubmitted { kill_error: None })
            },
            |group| {
                if began.elapsed() > COLLECTION_GRACE + POLL {
                    let _ = fs::remove_dir(&path);
                }
                unlinked(group)
            },
        )
        .expect("an uninterrupted caller sees the original pin unlink after the grace");
        assert!(began.elapsed() > COLLECTION_GRACE);
    }

    #[test]
    fn an_interrupt_or_cancel_ends_the_wait_after_any_failed_stop() {
        let refused = || RetirementError::new(RetirementStage::Stop, "manager refused Stop");
        let late = Duration::from_millis(100);
        for (failure, stop_after) in [
            (refused as fn() -> RetirementError, Duration::ZERO),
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
            |_, _| {
                Err(RetirementError::new(
                    RetirementStage::Stop,
                    "manager refused Stop",
                ))
            },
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
        let cutoff = Instant::now() + Duration::from_secs(5);
        pinned_with(
            pin,
            INVOCATION,
            cutoff,
            true,
            &|| false,
            |_, manager_end| {
                // The mock returns the timeout immediately. Inspect the allotted window
                // directly so scheduler delays cannot consume the reserved read time.
                assert!(
                    manager_end < cutoff,
                    "the manager must leave time to verify unlink"
                );
                fs::remove_dir(path).expect("the Stop took effect");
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
