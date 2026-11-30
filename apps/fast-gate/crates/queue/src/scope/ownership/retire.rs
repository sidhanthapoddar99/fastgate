//! Dispatch and verify retirement through the verified cgroup and its invocation.

use crate::bounded_io;
use fast_gate_process::process::scope::{
    RetirementError, RetirementStage, StopSubmitted, retire_invocation,
};
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const MIN_PROBE_WINDOW: Duration = Duration::from_millis(1);
/// How long a refused or failed manager call may still race with collection that systemd
/// had already begun. A refusal does not start collection, so waiting out the whole cutoff
/// would only delay an interrupted or cancelled caller.
const COLLECTION_GRACE: Duration = Duration::from_secs(1);

pub(super) fn pinned(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
) -> Result<(), RetirementError> {
    pinned_with(
        group,
        invocation,
        deadline,
        wait,
        retire_invocation,
        unlinked,
    )
}

fn pinned_with(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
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
        let manager_end = deadline - reserved;
        let (manager_error, wait_until) = match request(invocation, manager_end) {
            Ok(submitted) => (submitted.kill_error, deadline),
            Err(error) => (Some(error), collection_grace(deadline)),
        };
        verify_unlink(
            manager_error,
            first.err(),
            || probe(&group),
            || wait && retry_before(wait_until),
        )
    })
}

/// A Stop that the manager accepted is followed until the cutoff. After a failed call only a
/// collection already in progress can unlink the pin, so the wait is short.
fn collection_grace(deadline: Instant) -> Instant {
    deadline.min(Instant::now() + COLLECTION_GRACE)
}

fn verify_unlink(
    manager_error: Option<RetirementError>,
    mut read_error: Option<RetirementError>,
    mut probe: impl FnMut() -> Result<bool, RetirementError>,
    mut retry: impl FnMut() -> bool,
) -> Result<(), RetirementError> {
    loop {
        match probe() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => read_error = Some(error),
        }
        if !retry() {
            break;
        }
    }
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

fn retry_before(deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let Some(delay) = retry_delay(remaining) else {
        return false;
    };
    std::thread::sleep(delay);
    Instant::now() < deadline
}

fn retry_delay(remaining: Duration) -> Option<Duration> {
    // In the last partial interval leave time on both sides of the next probe.
    (remaining > MIN_PROBE_WINDOW).then(|| POLL.min(remaining / 2))
}

fn unlinked(group: &Arc<OwnedFd>) -> Result<bool, RetirementError> {
    let group = Arc::clone(group);
    bounded_io::with_deadline(move || Ok(rustix::fs::fstat(group.as_ref())?.st_nlink == 0))
        .map_err(|error| RetirementError::new(RetirementStage::UnlinkRead, error.to_string()))
}

fn linked() -> RetirementError {
    RetirementError::new(RetirementStage::UnlinkWait, "the cgroup is still linked")
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let deadline = Instant::now() + Duration::from_millis(80);
        let error = pinned_with(
            pin,
            INVOCATION,
            deadline,
            true,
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
    fn an_accepted_stop_follows_collection_past_the_grace() {
        let (_root, path, pin) = fixture();
        let began = Instant::now();
        pinned_with(
            pin,
            INVOCATION,
            began + Duration::from_secs(10),
            true,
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
            |_, _| {
                Err(RetirementError::new(
                    RetirementStage::Stop,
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
            |_, manager_end| {
                fs::remove_dir(path).expect("the Stop took effect");
                std::thread::sleep(manager_end.saturating_duration_since(Instant::now()));
                Err(RetirementError::new(
                    RetirementStage::Stop,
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
                RetirementStage::Stop,
                "Stop reply timed out",
            )),
            None,
            || {
                attempts += 1;
                unlinked(&group)
            },
            || {
                let Some(delay) = retry_delay(remaining) else {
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
