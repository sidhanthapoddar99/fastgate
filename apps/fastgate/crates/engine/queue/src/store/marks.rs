//! The cancel marks read by waiters and launchers. A mark belongs to a registered run.

use super::entries::{list, remove};
use super::{Store, io};
use crate::records::{encode, read};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_schedule::model::Registration;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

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
    /// Asks a waiting run to leave the queue.
    pub fn cancel(&self, run: &RunId) -> fastgate_diag::Result<()> {
        self.mark_cancel(run, None)
    }

    pub(crate) fn mark_cancel(&self, run: &RunId, seq: Option<u64>) -> fastgate_diag::Result<()> {
        self.place_mark(&self.dir("cancel"), &format!("{run}.json"), seq)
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

    fn cancel_mark(&self, run: &RunId) -> fastgate_diag::Result<Option<Placed>> {
        self.check_pinned()?;
        let path = self.cancel_path(run);
        let Some(placed) = read::<Placed>(&path)? else {
            return Ok(None);
        };
        if placed.format != fastgate_schedule::model::FORMAT {
            return Err(io(
                &path,
                "read",
                &std::io::Error::other("unknown cancel mark format"),
            ));
        }
        Ok(Some(placed))
    }

    /// Removes the cancel for `run`, once it has left.
    pub fn clear_cancel(&self, run: &RunId) -> fastgate_diag::Result<()> {
        remove(&self.dir("cancel").join(format!("{run}.json")))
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

    /// Removes cancel marks whose registered runs have left the queue.
    pub(crate) fn forget_cancels(&self, present: &BTreeSet<RunId>) -> fastgate_diag::Result<()> {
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
    ) -> fastgate_diag::Result<()> {
        let tmp = dir.join(format!(".mark-{}-{name}", std::process::id()));
        let path = dir.join(name);
        let placed = Placed {
            format: fastgate_schedule::model::FORMAT,
            at_ms: now_ms(),
            by_pid: std::process::id(),
            boot_id: Some(super::boot_id()?.to_owned()),
            registered,
        };
        let text = encode(&path, &placed, "written")?;
        std::fs::write(&tmp, text).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }
}

fn current_mark(path: &std::path::Path) -> fastgate_diag::Result<bool> {
    let Some(placed) = read::<Placed>(path)? else {
        return Ok(false);
    };
    placed.on_this_boot()
}
