//! What the home holds, read without creating or changing anything.
//!
//! Status reports what is wrong as findings, so a broken home can still be described; it fails only
//! when it cannot read the home at all: the root is not a folder, or cannot be listed. Only real
//! absence counts as absent. In a home whose format this build cannot use, or cannot tell, nothing
//! format-specific is probed.

mod entries;
mod store;
#[cfg(test)]
mod tests;

use crate::store::Schema;
use fastgate_base::fs::io_fault;
#[cfg(unix)]
use fastgate_diag::Location;
#[cfg(unix)]
use fastgate_diag::codes::home as code;
use fastgate_diag::{Diagnostic, Result};
use fastgate_store::Kind;
use fastgate_store::fault;
use fastgate_store::first_use;
use fastgate_store::version::{self, Version};
use fastgate_store::{Located, Source};
use serde::Serialize;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Status {
    pub path: PathBuf,
    pub source: Source,
    pub exists: bool,
    /// The two numbers in `VERSION`, when it could be read.
    pub version: Option<Version>,
    /// Whether `VERSION` is missing, present or unreadable.
    pub version_state: VersionState,
    /// What this build writes.
    pub this_build: Version,
    pub store: StoreInfo,
    pub entries: Vec<Entry>,
    /// What is wrong, as warnings: each names the fault and how to repair it.
    #[serde(skip)]
    pub findings: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VersionState {
    /// No `VERSION` file: a new home, or no home at all.
    Missing,
    Present,
    /// A `VERSION` that is malformed, not a regular file, or could not be read.
    Unreadable,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    pub owner: &'static str,
    pub holds: &'static str,
    pub state: State,
}

/// What is at an entry's path, looked at without following a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Absent,
    Present,
    /// A file where a folder belongs, or the other way round, or a pipe, socket or device.
    WrongKind,
    /// A symbolic link, which no entry below the root may be.
    Link,
    /// It could not be looked at.
    Unreadable,
    /// Not looked at, because the home's format is one this build cannot use or cannot tell.
    NotChecked,
}

/// The store as status sees it.
#[derive(Debug, Serialize)]
pub struct StoreInfo {
    pub state: StoreState,
    /// The two numbers, when `state` is `ready`.
    pub schema: Option<Schema>,
    /// Why the schema is not known, when `state` is `unknown`.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StoreState {
    Absent,
    /// The file exists but no schema step has run: first use, or a migration that was cut off.
    NotSetUp,
    Ready,
    Unknown,
}

impl StoreInfo {
    fn of(state: StoreState) -> Self {
        Self {
            state,
            schema: None,
            reason: None,
        }
    }

    fn unknown(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::of(StoreState::Unknown)
        }
    }
}

/// The home at `located`, as it is on disk now.
pub fn status(located: &Located) -> Result<Status> {
    let root = &located.path;
    let exists = root_exists(root)?;
    let mut s = Status {
        path: root.clone(),
        source: located.source,
        exists,
        version: None,
        version_state: VersionState::Missing,
        this_build: Version::OURS,
        store: StoreInfo::of(StoreState::Absent),
        entries: Vec::new(),
        findings: Vec::new(),
    };
    if !exists {
        s.entries = entries::all(root, entries::Look::Absent, &mut s.findings);
        return Ok(s);
    }
    s.findings.extend(open_to_others(root));
    let usable = read_version(&mut s)?;
    let look = if usable {
        entries::Look::Probe
    } else {
        entries::Look::Skip
    };
    s.entries = entries::all(root, look, &mut s.findings);
    s.store = if usable {
        store::info(root, &mut s.findings)
    } else {
        StoreInfo::unknown("the home's format is one this fastgate cannot use or tell")
    };
    Ok(s)
}

/// Whether the root exists as a folder this process can list. A link at the root is fine, because
/// the home resolves it once. Anything else at the root means the home cannot be read: an error.
fn root_exists(root: &Path) -> Result<bool> {
    match std::fs::metadata(root) {
        Ok(m) if m.is_dir() => {
            std::fs::read_dir(root).map_err(|e| io_fault(root, "listed", &e))?;
            Ok(true)
        }
        Ok(_) => Err(fault::wrong_kind(
            root,
            "not a folder, so it cannot be the home",
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => match std::fs::symlink_metadata(root) {
            Ok(_) => Err(fault::wrong_kind(root, "a link that points nowhere")),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_fault(root, "read", &e)),
        },
        Err(e) => Err(io_fault(root, "read", &e)),
    }
}

/// Reads `VERSION` into `s`. Returns whether the home's format is one this build can use: a missing
/// `VERSION` counts only when the home holds nothing a first use would not allow.
fn read_version(s: &mut Status) -> Result<bool> {
    match version::read(&s.path) {
        Ok(Some(v)) => {
            s.version = Some(v);
            s.version_state = VersionState::Present;
            match version::check(&s.path, v, s.this_build) {
                Ok(()) => Ok(true),
                Err(d) => Ok(found(s, *d)),
            }
        }
        Ok(None) => {
            let scan = first_use::scan(&s.path)?;
            if scan.is_clean() {
                return Ok(true);
            }
            Ok(found(s, first_use::unknown_state(&s.path, &scan)))
        }
        Err(d) => {
            s.version_state = VersionState::Unreadable;
            Ok(found(s, *d))
        }
    }
}

/// Records `d` as a finding; the home is then not usable.
fn found(s: &mut Status, d: Diagnostic) -> bool {
    s.findings.push(as_warning(d));
    false
}

#[cfg(unix)]
fn open_to_others(root: &Path) -> Option<Diagnostic> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(root).ok()?.permissions().mode();
    (mode & 0o077 != 0).then(|| {
        Diagnostic::warning(
            &code::OPEN_TO_OTHERS,
            format!(
                "{} has mode {:o}; other users can reach it",
                root.display(),
                mode & 0o777
            ),
        )
        .about("fastgate's home")
        .at(Location::file(root))
    })
}

#[cfg(not(unix))]
fn open_to_others(_root: &Path) -> Option<Diagnostic> {
    None
}

fn as_warning(mut d: Diagnostic) -> Diagnostic {
    d.severity = fastgate_diag::Severity::Warning;
    d
}
