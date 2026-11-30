//! Dispatch and verify retirement through the verified cgroup and its invocation.

use crate::bounded_io;
use fast_gate_process::process::scope::{
    RetirementError, RetirementStage, StopSubmitted, retire_invocation,
};
use rustix::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn pinned(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
) -> Result<(), RetirementError> {
    pinned_with(group, invocation, deadline, wait, retire_invocation)
}

fn pinned_with(
    group: OwnedFd,
    invocation: &str,
    deadline: Instant,
    wait: bool,
    request: impl FnOnce(&str, Instant) -> Result<StopSubmitted, RetirementError>,
) -> Result<(), RetirementError> {
    let group = Arc::new(group);
    bounded_io::within(Some(deadline), || {
        if unlinked(&group)? {
            return Ok(());
        }
        let request = request(invocation, deadline);
        let manager_error = match &request {
            Ok(submitted) => submitted.kill_error.as_ref(),
            Err(error) => Some(error),
        };
        if unlinked(&group).map_err(|error| with_manager_error(error, manager_error))? {
            return Ok(());
        }
        let submitted = request?;
        if !wait {
            let error =
                RetirementError::new(RetirementStage::UnlinkWait, "the cgroup is still linked");
            return Err(with_manager_error(error, submitted.kill_error.as_ref()));
        }
        wait_for_unlink(&group, deadline, submitted.kill_error.as_ref())
    })
}

fn wait_for_unlink(
    group: &Arc<OwnedFd>,
    deadline: Instant,
    manager_error: Option<&RetirementError>,
) -> Result<(), RetirementError> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let error = RetirementError::new(
                RetirementStage::UnlinkWait,
                "the cgroup stayed linked until the deadline",
            );
            return Err(with_manager_error(error, manager_error));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
        if unlinked(group).map_err(|error| with_manager_error(error, manager_error))? {
            return Ok(());
        }
    }
}

fn unlinked(group: &Arc<OwnedFd>) -> Result<bool, RetirementError> {
    let group = Arc::clone(group);
    bounded_io::with_deadline(move || Ok(rustix::fs::fstat(group.as_ref())?.st_nlink == 0))
        .map_err(|error| RetirementError::new(RetirementStage::UnlinkRead, error.to_string()))
}

fn with_manager_error(
    mut error: RetirementError,
    manager_error: Option<&RetirementError>,
) -> RetirementError {
    if let Some(manager_error) = manager_error {
        error.detail = format!("{}. Earlier {manager_error}", error.detail);
    }
    error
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
        let retired = pinned_with(pin, INVOCATION, deadline, true, |invocation, cutoff| {
            assert_eq!(invocation, INVOCATION);
            assert_eq!(cutoff, deadline);
            fs::remove_dir(&path).expect("another collector removes the old inode");
            fs::create_dir(&path).expect("a different inode reuses the name");
            Err(RetirementError::new(
                RetirementStage::Stop,
                "old invocation gone",
            ))
        });
        retired.expect("unlink of the original pin proves retirement");
        assert!(path.is_dir(), "the new inode remains linked");
    }

    #[test]
    fn a_failed_stop_keeps_the_error_when_the_original_pin_remains_linked() {
        let (_root, path, pin) = fixture();
        let deadline = Instant::now() + Duration::from_secs(3);
        let error = pinned_with(pin, INVOCATION, deadline, true, |_, _| {
            Err(RetirementError::new(
                RetirementStage::Stop,
                "manager refused Stop",
            ))
        })
        .expect_err("a linked original inode is not retired");
        assert_eq!(error.stage, RetirementStage::Stop);
        assert_eq!(error.detail, "manager refused Stop");
        assert!(path.is_dir());
    }
}
