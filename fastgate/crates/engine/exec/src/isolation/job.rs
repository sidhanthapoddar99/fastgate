//! The Windows backend: each unit is a Job Object. A lease's unit is a named run Job that its
//! launcher creates, holds the only handle of, and stays outside of, so ending the Job never ends
//! the launcher, and the kernel ends the tree when the launcher's handle closes. A target's unit is
//! an unnamed Job nested in it, and a case's unit one nested in the target's.
//!
//! The rules that decide what a reading means are plain functions over the [`query::JobQuery`]
//! seam and the values it returns, so they are tested on every platform. Only the calls that read
//! or change a Job are Windows code.

pub mod emptied;
pub mod evidence;
pub mod limits;
pub mod presence;
pub(crate) mod producer;
pub mod query;
pub mod start;

#[cfg(windows)]
pub(crate) mod backend;
#[cfg(windows)]
pub(crate) mod held;
#[cfg(windows)]
pub(crate) mod os;

#[cfg(windows)]
pub use held::{Held, Running};
#[cfg(windows)]
pub use start::{JobChild, Plan};

/// The Job backend. It keeps no state of its own: every Job it acts on is named by a unit or a
/// record.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driver;

/// Where every run Job's name starts. `Local\` keeps the name in the creator's session.
pub const RUN_JOB_PREFIX: &str = "Local\\fastgate-";

/// Read the counter of the worker's own run Job. Never hold the handle across a check,
/// because the last handle closing is what ends the tree if the launcher dies.
#[cfg(windows)]
pub(crate) fn run_cpu(handle: &super::handle::Handle) -> Option<std::time::Duration> {
    let super::handle::Handle::Job { name, .. } = handle else {
        return None;
    };
    if !is_run_job_name(name) {
        return None;
    }
    let job = os::Job::open_to_read(name).ok()?;
    if !job.holds_self().ok()? {
        return None;
    }
    job.cpu().ok()
}

/// Whether the commit cap of the run Job named `name` refused nothing so far, read from the Job
/// itself. An error says why that is not shown: the cap was reached, or the Job could not be read.
#[cfg(windows)]
pub fn run_job_cap_clear(name: &str) -> Result<(), String> {
    if !is_run_job_name(name) {
        return Err(format!("{name} names no run Job"));
    }
    let (limit, peak) = os::Job::open_to_read(name)
        .and_then(|job| job.commit())
        .map_err(|e| format!("the run Job's commit could not be read ({e})"))?;
    limits::commit_cap_clear(limit, peak)
}

/// The name of a run Job for `registration`, with a random `nonce` in hex so no two runs, and no
/// run and a reused registration, ever share one.
pub fn run_job_name(registration: &str, nonce: &str) -> String {
    format!("{RUN_JOB_PREFIX}{registration}-{nonce}")
}

/// Whether `name` has the shape of a run Job's name, so a name read from a record or the
/// environment is never used to open some other object.
pub fn is_run_job_name(name: &str) -> bool {
    name.strip_prefix(RUN_JOB_PREFIX)
        .and_then(|rest| rest.rsplit_once('-'))
        .is_some_and(|(registration, nonce)| {
            !registration.is_empty()
                && registration
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                && nonce.len() == 32
                && nonce.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

#[cfg(all(test, windows))]
mod windows_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_jobs_name_carries_its_registration_and_a_nonce() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let name = run_job_name("run-7.3", nonce);
        assert_eq!(name, format!("Local\\fastgate-run-7.3-{nonce}"));
        assert!(is_run_job_name(&name));
    }

    #[test]
    fn a_name_of_any_other_shape_is_never_a_run_job() {
        let nonce = "0123456789abcdef0123456789abcdef";
        for name in [
            format!("Global\\fastgate-run-{nonce}"),
            format!("Local\\fastgate--{nonce}"),
            "Local\\fastgate-run-short".to_owned(),
            format!("Local\\fastgate-run\\x-{nonce}"),
            format!("Local\\fastgate-run-{}", "g".repeat(32)),
        ] {
            assert!(!is_run_job_name(&name), "{name}");
        }
    }
}
