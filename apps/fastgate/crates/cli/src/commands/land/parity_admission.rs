//! The pinned queue coordinator reports admission to the parity adapter, even on old trees.

use super::fault;
use fastgate_diag::{Code, Diagnostic, Result, codes::queue as code};
use fastgate_queue::{Class, Lease, Priority, Queue, Request};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const ENV: &str = "FG_LANDING_POSTSUBMIT_ADMISSION_DIR";
pub const PROTECTED: &str = "FG_LANDING_POSTSUBMIT_PROTECTED";
const FILE: &str = "queue-admission.json";
const CODES: &[&Code] = &[
    &code::WOULD_WAIT,
    &code::ADMISSION_EXPIRED,
    &code::SPECULATION_UNAVAILABLE,
    &code::NEVER_FITS,
    &code::QUEUE_CUTOVER_BUSY,
    &code::FOREGROUND_PREEMPTED,
];

#[derive(Deserialize, Serialize)]
struct Failure {
    code: String,
    cause: String,
}

pub struct Admission {
    pub directory: PathBuf,
    pub protected: bool,
}

/// Interpret the postsubmit request in the pin, so historical wrappers can use the same grant.
pub fn prepare(queue: &Queue, request: &mut Request) -> Result<Option<Admission>> {
    let Some(directory) = (request.class == Class::Speculative)
        .then(directory)
        .flatten()
    else {
        return Ok(None);
    };
    queue
        .check_speculative_capacity(&request.run)
        .and_then(|()| queue.check_postsubmit_capacity(request))
        .inspect_err(|why| record(&directory, why))?;
    let protected = std::env::var_os(PROTECTED).is_some_and(|mode| mode == "1");
    if protected {
        request.class = Class::Suite;
        request.priority = Priority::Normal;
    }
    Ok(Some(Admission {
        directory,
        protected,
    }))
}

fn directory() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os(ENV)?);
    let metadata = dir.symlink_metadata().ok()?;
    (dir.is_absolute()
        && metadata.is_dir()
        && metadata.mode() & 0o777 == 0o700
        && metadata.uid() == rustix::process::geteuid().as_raw())
    .then_some(dir)
}

pub fn record(directory: &Path, diagnostic: &Diagnostic) {
    if CODES.iter().any(|code| code.id == diagnostic.code.id) {
        let evidence = Failure {
            code: diagnostic.code.id.to_owned(),
            cause: diagnostic.cause.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec(&evidence) {
            let _ = fastgate_home::atomic::create_new(&directory.join(FILE), &bytes);
        }
    }
}

pub fn record_preemption(directory: &Path, lease: &Lease) {
    if lease.foreground_preempted().unwrap_or(false) {
        record(
            directory,
            &Diagnostic::error(
                &code::FOREGROUND_PREEMPTED,
                "foreground work preempted this postsubmit attempt",
            ),
        );
    }
}

pub fn check(directory: &Path, launched: bool) -> Result<()> {
    let file = directory.join(FILE);
    let Some(bytes) = fastgate_home::regular::read(&file, 4096)
        .map_err(|why| fault(format!("cannot read {}: {why:?}", file.display())))?
    else {
        return Ok(());
    };
    let failure: Failure = serde_json::from_slice(&bytes)
        .map_err(|why| fault(format!("{}: {why}", file.display())))?;
    let kind = CODES
        .iter()
        .copied()
        .find(|code| code.id == failure.code)
        .ok_or_else(|| fault("the parity wrapper supplied an unknown admission result"))?;
    if launched && kind.id != code::FOREGROUND_PREEMPTED.id {
        return Err(fault(
            "the parity wrapper supplied an admission refusal after launch",
        ));
    }
    Err(Diagnostic::error(kind, failure.cause).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_typed_admission_failures_cross_the_parity_handoff() {
        let reports = tempfile::tempdir().unwrap();
        let dir = reports.path();
        record(
            dir,
            &Diagnostic::error(&code::COMMAND_NOT_RUN, "could not prove retirement"),
        );
        assert!(check(dir, false).is_ok());
        record(
            dir,
            &Diagnostic::error(&code::WOULD_WAIT, "foreground work is holding the lease"),
        );
        record(
            dir,
            &Diagnostic::error(&code::NEVER_FITS, "would overwrite the first result"),
        );
        let why = check(dir, false).unwrap_err();
        assert_eq!(why.code.id, code::WOULD_WAIT.id);
        assert_eq!(why.cause, "foreground work is holding the lease");
        assert_eq!(
            check(dir, true).unwrap_err().code.id,
            fastgate_diag::codes::run::CANNOT_START.id
        );
    }
}
