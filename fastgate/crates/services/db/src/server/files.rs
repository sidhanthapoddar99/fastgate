//! The server folder's files, and the errors about them and about SQL.

use super::Record;
use crate::wire;
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::{Path, PathBuf};

/// The format of `server.json`. A record in another format is not this build's to use.
pub(super) const RECORD_FORMAT: u32 = 1;

/// Mark the server used now.
pub fn touch(dir: &Path) -> fastgate_diag::Result<()> {
    let path = dir.join("used");
    std::fs::write(&path, b"").map_err(|e| state_error(&path, "written", &e))
}

/// The record in `dir`, or `None` when there is none.
pub fn read_record(dir: &Path) -> fastgate_diag::Result<Option<Record>> {
    let path = dir.join("server.json");
    let bad = |why: String| {
        Diagnostic::error(&code::BAD_STATE, format!("{}: {why}", path.display())).boxed()
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            // The format is read first: a record another fastgate wrote is refused before anything
            // is collected, built or removed on its server.
            let doc: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| bad(format!("not a server record: {e}")))?;
            match doc["format"].as_u64() {
                Some(f) if f == u64::from(RECORD_FORMAT) => {}
                found => {
                    return Err(bad(format!(
                        "a server record in format {}; this fastgate reads format {RECORD_FORMAT}, so it leaves this server to the fastgate that wrote it",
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

pub fn read_password(dir: &Path) -> fastgate_diag::Result<String> {
    let path = dir.join("password");
    let text = std::fs::read_to_string(&path).map_err(|e| state_error(&path, "read", &e))?;
    Ok(text.trim().to_owned())
}

/// Each run file and cleanup record in the server folder `dir`; none when it has no runs folder.
pub(crate) fn run_paths(
    dir: &Path,
) -> fastgate_diag::Result<impl Iterator<Item = fastgate_diag::Result<PathBuf>>> {
    let folder = dir.join("runs");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(state_error(&folder, "read", &e)),
    };
    let paths = entries.into_iter().flatten().map(move |entry| {
        entry
            .map(|entry| entry.path())
            .map_err(|e| state_error(&folder, "read", &e))
    });
    Ok(paths.filter(|path| {
        path.as_ref().map_or(true, |path| {
            path.extension()
                .is_some_and(|ext| ext == "json" || ext == crate::runfile::CLOSING_EXTENSION)
        })
    }))
}

/// Whether a client could still hold a copy on this server.
pub(crate) fn has_run_files(dir: &Path) -> fastgate_diag::Result<bool> {
    let first = run_paths(dir)?.next().transpose()?;
    Ok(first.is_some())
}

pub(super) fn write_private(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<()> {
    let _ = fastgate_base::fs::atomic::write(path, bytes)?;
    Ok(())
}

pub fn state_error(path: &Path, what: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Diagnostic::io(&code::BAD_STATE, path, what, e).boxed()
}

pub fn sql_error(job: &str, e: &wire::PgError) -> Box<Diagnostic> {
    // A wait for the broker's own places that met its target's deadline is contention, not a
    // refused statement: other runs held the server, as when it has no free connection.
    let code = match e {
        wire::PgError::Busy(_) => &code::SERVER_FULL,
        _ => &code::SQL_FAILED,
    };
    Diagnostic::error(code, format!("could not {job}: {e}")).boxed()
}
