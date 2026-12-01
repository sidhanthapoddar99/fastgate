//! The server folder's files, and the errors about them and about SQL.

use super::Record;
use crate::wire;
use fast_gate_diag::{Diagnostic, codes::db as code};
use std::path::Path;

/// The format of `server.json`. A record in another format is not this build's to use.
pub(super) const RECORD_FORMAT: u32 = 1;

/// Mark the server used now.
pub fn touch(dir: &Path) -> fast_gate_diag::Result<()> {
    let path = dir.join("used");
    std::fs::write(&path, b"").map_err(|e| state_error(&path, "written", &e))
}

/// The record in `dir`, or `None` when there is none.
pub fn read_record(dir: &Path) -> fast_gate_diag::Result<Option<Record>> {
    let path = dir.join("server.json");
    let bad = |why: String| {
        Box::new(Diagnostic::error(
            &code::BAD_STATE,
            format!("{}: {why}", path.display()),
        ))
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            // The format is read first: a record another fast-gate wrote is refused before anything
            // is collected, built or removed on its server.
            let doc: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| bad(format!("not a server record: {e}")))?;
            match doc["format"].as_u64() {
                Some(f) if f == u64::from(RECORD_FORMAT) => {}
                found => {
                    return Err(bad(format!(
                        "a server record in format {}; this fast-gate reads format {RECORD_FORMAT}, so it leaves this server to the fast-gate that wrote it",
                        found.map_or("(none)".into(), |f| f.to_string())
                    )));
                }
            }
            serde_json::from_value(doc)
                .map(Some)
                .map_err(|e| bad(format!("not a server record: {e}")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(state_error(&path, "read", &e)),
    }
}

pub fn read_password(dir: &Path) -> fast_gate_diag::Result<String> {
    let path = dir.join("password");
    let text = std::fs::read_to_string(&path).map_err(|e| state_error(&path, "read", &e))?;
    Ok(text.trim().to_owned())
}

/// Whether a client could still hold a copy on this server.
pub(crate) fn has_run_files(dir: &Path) -> fast_gate_diag::Result<bool> {
    let path = dir.join("runs");
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(state_error(&path, "read", &e)),
    };
    for entry in entries {
        if entry
            .map_err(|e| state_error(&path, "read", &e))?
            .path()
            .extension()
            .is_some_and(|ext| ext == "json" || ext == crate::runfile::CLOSING_EXTENSION)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn write_private(path: &Path, bytes: &[u8]) -> fast_gate_diag::Result<()> {
    let _ = fast_gate_home::atomic::write(path, bytes)?;
    Ok(())
}

pub fn state_error(path: &Path, what: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::BAD_STATE,
        format!("{} could not be {what}: {e}", path.display()),
    ))
}

pub fn sql_error(job: &str, e: &wire::PgError) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::SQL_FAILED,
        format!("could not {job}: {e}"),
    ))
}
