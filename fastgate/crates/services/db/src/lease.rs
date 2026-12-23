//! A copy's lease: the file `<cases>/<copy>.copy.json` that says a copy is this run's, and holds
//! everything its cleanup needs. It is written before the copy's `CREATE DATABASE`, so no copy
//! exists without one. It is removed only once `before-drop` and the drop have both succeeded, so a
//! cleanup that failed, or never ran because its owner died, can run again from the lease alone.

use crate::copy::Copy;
use crate::runfile::RunFile;
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The ending every lease file has, and no case record has.
pub const SUFFIX: &str = ".copy.json";

/// Who made a copy, and so who drops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum By {
    /// `wrap-db`, which drops it when its test ends.
    Wrap,
    /// `db copy`, whose caller drops it with `db drop`, or the session's end does.
    Handout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Transition {
    Parking,
    Resuming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PoolState {
    Filling,
    Ready,
    Retiring,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub name: String,
    pub shard: usize,
    pub schemas: Vec<String>,
    /// The case the copy is for, which a hook's `cases` filter matches.
    pub case: Option<String>,
    pub by: By,
    /// The process that owns the copy, given to the hooks: the wrapper, or `db copy`'s caller.
    pub owner_pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner_birth: Option<String>,
    /// A worker copy with connections disabled, which occupies no active slot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) transition: Option<Transition>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) before_drop_done: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) hook_in_flight: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pool: Option<PoolState>,
}

impl Lease {
    pub fn new(planned: &Copy, shard: usize, case: Option<&str>, by: By, owner_pid: u32) -> Self {
        Lease {
            name: planned.name.clone(),
            shard,
            schemas: planned.schemas.clone(),
            case: case.map(str::to_owned),
            by,
            owner_pid,
            owner_birth: crate::procs::start_time(owner_pid).ok().flatten(),
            parked: false,
            transition: None,
            before_drop_done: false,
            hook_in_flight: false,
            pool: None,
        }
    }

    /// A PID alone cannot identify the original borrower after it exits.
    pub(crate) fn owned_by(&self, pid: u32) -> bool {
        self.owner_pid == pid
            && self.owner_birth.is_some()
            && crate::procs::start_time(pid).ok().flatten() == self.owner_birth
    }

    /// Both sides of a transition stay charged until the new server state is recorded.
    pub(crate) fn charges(&self, parked: bool) -> bool {
        self.transition.is_some()
            || (self.parked == parked && !(self.parked && self.pool.is_some()))
    }

    pub(crate) fn online(&self) -> bool {
        !self.parked && self.transition.is_none()
    }

    /// Whether a case holds room on the server for this copy's connections and one of the broker's.
    /// A pool's copy has none: a standby one has no case yet, and the case of a used one gave its
    /// room to the next. Nor has a parked copy, whose worker's room pays for its active one.
    pub(crate) fn has_room(&self) -> bool {
        self.online() && self.pool.is_none()
    }

    /// The name of the room that pays for the broker's connections of this copy, which is the
    /// copy's own, if it has one.
    pub(crate) fn room(&self) -> Option<&str> {
        self.has_room().then_some(self.name.as_str())
    }

    /// Records that the copy's room has a connection to spare for the broker: the copy is made and
    /// no connection that made it is left. Without the record a drop only waits for a place.
    pub(crate) fn keep_spare(&self, cases_dir: &Path) {
        let _ = std::fs::File::create(self.spare(cases_dir));
    }

    /// Takes the spare connection of the copy's room, which one drop can do once, whatever process
    /// asks: an earlier drop that failed, or whose process was killed, may still have its own open.
    pub(crate) fn take_spare(&self, cases_dir: &Path) -> bool {
        std::fs::remove_file(self.spare(cases_dir)).is_ok()
    }

    fn spare(&self, cases_dir: &Path) -> PathBuf {
        cases_dir.join(format!("{}.spare", self.name))
    }

    pub fn copy(&self, run: &RunFile) -> Copy {
        Copy {
            name: self.name.clone(),
            schemas: self.schemas.clone(),
            password: run.copy_password(&self.name),
        }
    }

    pub fn path(cases_dir: &Path, name: &str) -> PathBuf {
        cases_dir.join(format!("{name}{SUFFIX}"))
    }

    /// Write the lease, private to its owner, before anything is made under its name.
    pub fn write(&self, cases_dir: &Path) -> fastgate_diag::Result<()> {
        let json = serde_json::to_vec(self).expect("a lease serialises");
        fastgate_base::fs::atomic::write(&Self::path(cases_dir, &self.name), &json).map(|_| ())
    }

    /// Reserve a name without replacing an earlier copy's intent.
    pub(crate) fn reserve(&self, cases_dir: &Path) -> fastgate_diag::Result<bool> {
        let json = serde_json::to_vec(self).expect("a lease serialises");
        fastgate_base::fs::atomic::create_new(&Self::path(cases_dir, &self.name), &json)
            .map(|(created, _)| created)
    }

    pub fn read(path: &Path) -> fastgate_diag::Result<Lease> {
        let bytes = std::fs::read(path).map_err(|e| bad(path, &e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| bad(path, &e.to_string()))
    }

    /// Remove the lease once its copy is cleaned up. A lease already gone is fine.
    pub fn remove(cases_dir: &Path, name: &str) -> fastgate_diag::Result<()> {
        match std::fs::remove_file(Self::path(cases_dir, name)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(bad(&Self::path(cases_dir, name), &e.to_string())),
        }
    }
}

/// The lease files in `cases_dir`. A folder that cannot be read is an error, because its copies'
/// cleanup would then be skipped without a word.
pub fn list(cases_dir: &Path) -> fastgate_diag::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(cases_dir).map_err(|e| bad(cases_dir, &e.to_string()))?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| bad(cases_dir, &e.to_string()))?.path();
        if path.to_string_lossy().ends_with(SUFFIX) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn bad(path: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::DROP_FAILED,
        format!("the copy lease {} cannot be used: {why}", path.display()),
    )
    .boxed()
}
