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
    boot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registered: Option<u64>,
}

impl Placed {
    fn on_this_boot(&self) -> fastgate_diag::Result<bool> {
        Ok(self.boot_id == super::boot_id()?)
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

    /// A failed mark lookup says nothing about whether the command may start.
    pub(crate) fn cancelled(&self, registration: &Registration) -> fastgate_diag::Result<bool> {
        // A numberless mark was protected by the same lock and cleared on registration.
        Ok(match self.cancel_mark(&registration.run)? {
            Some(placed) => {
                placed.on_this_boot()?
                    && placed.registered.is_none_or(|seq| seq == registration.seq)
            }
            None => false,
        })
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
            if let Some(run) = super::run_of(&path)
                && current_mark(&path)?
            {
                runs.insert(run);
            }
        }
        Ok(runs)
    }

    /// Removes cancel marks whose registered runs have left the queue, and those of an earlier
    /// boot, which nothing reads.
    pub(crate) fn forget_cancels(&self, present: &BTreeSet<RunId>) -> fastgate_diag::Result<()> {
        for path in list(&self.dir("cancel"))? {
            let Some(run) = super::run_of(&path) else {
                continue;
            };
            if !present.contains(&run) || !current_mark(&path)? {
                remove(&path)?;
            }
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
            boot_id: super::boot_id()?.to_owned(),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing reads a mark from before the last start, so the clean-up takes it, also when a run
    /// of that name waits now. A mark of a waiting run from this boot stays.
    #[test]
    fn a_mark_of_an_earlier_boot_is_removed() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let run = |name: &str| RunId::new(name).expect("run");
        let (gone, waits, asked) = (run("gone"), run("waits"), run("asked"));
        for name in [&gone, &waits, &asked] {
            store.cancel(name).expect("mark");
        }
        for name in [&gone, &waits] {
            let path = store.cancel_path(name);
            let mut mark: Placed = read(&path).expect("read").expect("mark");
            mark.boot_id = "an-earlier-boot".into();
            std::fs::write(&path, serde_json::to_vec(&mark).expect("json")).expect("write");
        }
        let present = BTreeSet::from([waits.clone(), asked.clone()]);
        store.forget_cancels(&present).expect("forget");
        assert!(!store.cancel_path(&gone).exists());
        assert!(!store.cancel_path(&waits).exists());
        assert!(store.cancel_path(&asked).exists());
    }
}
