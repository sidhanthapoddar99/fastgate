//! Holds and cancels: marks `fastgate queue` leaves for waiting runs to read. A hold keeps a run,
//! or every run of a project, from starting until it is released. A cancel tells one waiting run
//! to leave the queue.

use super::entries::{list, remove};
use super::{Store, io};
use crate::model::{Registration, RunId, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// What a hold or a cancel names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    Run(RunId),
    /// A project ID, already checked to be a safe file name.
    Project(String),
}

impl Mark {
    fn file_name(&self) -> String {
        match self {
            Self::Run(r) => format!("run-{r}.json"),
            Self::Project(p) => format!("project-{p}.json"),
        }
    }
}

/// The holds in place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Holds {
    pub runs: BTreeSet<RunId>,
    pub projects: BTreeSet<String>,
}

/// What a mark file holds: when it was placed, and by which process.
#[derive(Debug, Serialize, Deserialize)]
struct Placed {
    format: u32,
    at_ms: u64,
    by_pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registered: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    foreground_preemption: bool,
}

impl Placed {
    fn on_this_boot(&self) -> fastgate_diag::Result<bool> {
        Ok(match self.boot_id.as_deref() {
            Some(id) => id == super::boot_id()?,
            None => true,
        })
    }
}

impl Store {
    /// Places a hold. Placing one twice is the same as once.
    pub fn hold(&self, mark: &Mark) -> fastgate_diag::Result<()> {
        self.place_mark(&self.hold_dir(mark), &mark.file_name(), None, false)
    }

    /// Removes a hold. Whether one was there is returned.
    pub fn release(&self, mark: &Mark) -> fastgate_diag::Result<bool> {
        let path = self.hold_dir(mark).join(mark.file_name());
        let was = path.exists();
        remove(&path)?;
        Ok(was)
    }

    /// Asks a waiting run to leave the queue.
    pub fn cancel(&self, run: &RunId) -> fastgate_diag::Result<()> {
        self.mark_cancel(run, None)
    }

    pub(crate) fn mark_cancel(&self, run: &RunId, seq: Option<u64>) -> fastgate_diag::Result<()> {
        self.place_mark(&self.dir("cancel"), &format!("{run}.json"), seq, false)
    }

    pub(crate) fn mark_foreground_preemption(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<()> {
        self.place_mark(
            &self.dir("cancel"),
            &format!("{}.json", registration.run),
            Some(registration.seq),
            true,
        )
    }

    /// Where the cancel for `run` is placed.
    pub fn cancel_path(&self, run: &RunId) -> PathBuf {
        self.dir("cancel").join(format!("{run}.json"))
    }

    /// Whether a cancel for `run` is placed.
    pub fn is_cancelled(&self, run: &RunId) -> bool {
        current_mark(&self.cancel_path(run)).unwrap_or(true)
    }

    /// A failed mark lookup says nothing about whether the command may start.
    pub(crate) fn cancelled(&self, registration: &Registration) -> fastgate_diag::Result<bool> {
        if let Some(placed) = self.cancel_mark(&registration.run)?
            && placed.on_this_boot()?
            && placed.registered.is_none_or(|seq| seq == registration.seq)
        {
            // A numberless older mark was protected by the same lock and cleared on registration.
            return Ok(true);
        }
        self.job_cancelled(registration)
    }

    /// A foreground preemption requires a typed mark for this exact registration on this boot.
    pub(crate) fn foreground_preempted(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<bool> {
        let Some(placed) = self.cancel_mark(&registration.run)? else {
            return Ok(false);
        };
        Ok(placed.foreground_preemption
            && placed.registered == Some(registration.seq)
            && placed.boot_id.as_deref() == Some(super::boot_id()?))
    }

    fn cancel_mark(&self, run: &RunId) -> fastgate_diag::Result<Option<Placed>> {
        self.check_pinned()?;
        let path = self.cancel_path(run);
        let Some(bytes) = super::open::read_small(&path)? else {
            return Ok(None);
        };
        let placed: Placed =
            serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if placed.format != crate::model::FORMAT {
            return Err(io(
                &path,
                "read",
                &std::io::Error::other("unknown cancel mark format"),
            ));
        }
        Ok(Some(placed))
    }

    /// Removes any hold or cancel left for `run` by an earlier run with its ID, which was killed
    /// before it could. Called when a run first registers, under the admission lock: a mark that
    /// exists then belongs to no live run, because steering refuses a run that is not in the queue.
    pub(crate) fn clear_stale(&self, run: &RunId) -> fastgate_diag::Result<()> {
        remove(&self.dir("holds").join(Mark::Run(run.clone()).file_name()))?;
        self.clear_cancel(run)
    }

    /// Removes the cancel for `run`, once it has left.
    pub fn clear_cancel(&self, run: &RunId) -> fastgate_diag::Result<()> {
        remove(&self.dir("cancel").join(format!("{run}.json")))
    }

    fn hold_dir(&self, mark: &Mark) -> PathBuf {
        match mark {
            Mark::Run(_) => self.dir("holds"),
            Mark::Project(_) => self.shared_root().join("holds"),
        }
    }

    pub(crate) fn holds(&self) -> fastgate_diag::Result<Holds> {
        let mut holds = Holds::default();
        for path in list(&self.dir("holds"))? {
            if let Some(run) = hold_name(&path, "run-").and_then(|r| RunId::new(r).ok())
                && current_mark(&path)?
            {
                holds.runs.insert(run);
            }
        }
        for path in list(&self.shared_root().join("holds"))? {
            if let Some(project) = hold_name(&path, "project-")
                && current_mark(&path)?
            {
                holds.projects.insert(project.to_owned());
            }
        }
        Ok(holds)
    }

    pub(crate) fn cancels(&self) -> fastgate_diag::Result<BTreeSet<RunId>> {
        let mut runs = BTreeSet::new();
        for path in list(&self.dir("cancel"))? {
            if let Some(run) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| RunId::new(s).ok())
                && current_mark(&path)?
            {
                runs.insert(run);
            }
        }
        Ok(runs)
    }

    /// Removes run holds and cancels whose run is in the queue no longer. Project holds stay
    /// until released, because they are meant for runs not started yet.
    pub(crate) fn forget_marks(&self, present: &BTreeSet<RunId>) -> fastgate_diag::Result<()> {
        for run in self.holds()?.runs.difference(present) {
            remove(&self.dir("holds").join(Mark::Run(run.clone()).file_name()))?;
        }
        for run in self.cancels()?.difference(present) {
            self.clear_cancel(run)?;
        }
        Ok(())
    }

    fn place_mark(
        &self,
        dir: &std::path::Path,
        name: &str,
        registered: Option<u64>,
        foreground_preemption: bool,
    ) -> fastgate_diag::Result<()> {
        let tmp = dir.join(format!(".mark-{}-{name}", std::process::id()));
        let path = dir.join(name);
        let placed = Placed {
            format: crate::model::FORMAT,
            at_ms: now_ms(),
            by_pid: std::process::id(),
            boot_id: Some(super::boot_id()?.to_owned()),
            registered,
            foreground_preemption,
        };
        let text = serde_json::to_vec(&placed).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&tmp, text).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }
}

fn hold_name<'a>(path: &'a std::path::Path, prefix: &str) -> Option<&'a str> {
    if !super::entries::is_json(path) {
        return None;
    }
    path.file_stem()?.to_str()?.strip_prefix(prefix)
}

fn current_mark(path: &std::path::Path) -> fastgate_diag::Result<bool> {
    let Some(bytes) = super::open::read_small(path)? else {
        return Ok(false);
    };
    let placed: Placed = serde_json::from_slice(&bytes).map_err(|e| io(path, "read", &e.into()))?;
    placed.on_this_boot()
}
