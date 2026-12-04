//! The pinned queue coordinator reports admission to the parity adapter, even on old trees.

use super::fault;
use fastgate_diag::{Code, Diagnostic, Result, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const ENV: &str = "FG_LANDING_POSTSUBMIT_ADMISSION_DIR";
const FILE: &str = "queue-admission.json";
const CODES: &[&Code] = &[
    &code::WOULD_WAIT,
    &code::ADMISSION_EXPIRED,
    &code::SPECULATION_UNAVAILABLE,
    &code::NEVER_FITS,
    &code::QUEUE_CUTOVER_BUSY,
];

#[derive(Deserialize, Serialize)]
struct Failure {
    code: String,
    cause: String,
}

pub fn directory() -> Option<PathBuf> {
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

pub fn check(directory: &Path) -> Result<()> {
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
        assert!(check(dir).is_ok());
        record(
            dir,
            &Diagnostic::error(&code::WOULD_WAIT, "foreground work is holding the lease"),
        );
        record(
            dir,
            &Diagnostic::error(&code::NEVER_FITS, "would overwrite the first result"),
        );
        let why = check(dir).unwrap_err();
        assert_eq!(why.code.id, code::WOULD_WAIT.id);
        assert_eq!(why.cause, "foreground work is holding the lease");
    }
}
