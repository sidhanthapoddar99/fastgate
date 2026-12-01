//! Durable retirement witnesses for resource owners whose cleanup can outlast the queue archive.

use super::{Liveness, Store, check_dir, io, make_dir, unknown};
use crate::model::Registration;
use crate::{RunId, TreeState};
use fast_gate_diag::Result;
use fast_gate_home::atomic::{self, Written};
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, serde::Serialize)]
struct Witness {
    registration: Registration,
    retired: bool,
}

impl Store {
    /// Retain an exact, live registration until the consumer releases its resources.
    pub(crate) fn retain_tree(&self, registration: &Registration) -> Result<()> {
        let run = &registration.run;
        let _admission = self.admission()?;
        self.check_pinned()?;
        let path = self.lease_path(run);
        if super::liveness(&path) != Liveness::Alive {
            return Err(unknown(run, "retention requires the locked lease"));
        }
        self.registered_launch(registration)?;
        let dir = self.retention_dir();
        make_dir(&dir)?;
        std::fs::File::open(self.shared_root())
            .and_then(|file| file.sync_all())
            .map_err(|error| io(&dir, "flushed", &error))?;
        let path = dir.join(format!("{run}.json"));
        if super::read_small(&path)?.is_some() {
            return Err(unknown(
                run,
                "this name already has a retained registration",
            ));
        }
        save(
            &path,
            &Witness {
                registration: registration.clone(),
                retired: false,
            },
        )
    }

    /// Drive the normal queue cleanup for an ended borrower whose starter did not settle it.
    pub fn settle_retained_tree(&self, run: &RunId) -> Result<TreeState> {
        let scheduled = {
            let admission = self.admission()?;
            let active = self.lease_path(run);
            if let Some((_, witness)) = self.retention(run)?
                && self
                    .read_lease(&active)?
                    .is_some_and(|lease| lease.ticket.registration() == witness.registration)
                && self.lease_liveness(&active) == Liveness::Retiring
            {
                self.schedule_retirement(&admission, &[active])?;
                true
            } else {
                false
            }
        };
        if scheduled {
            self.cleanup();
        }
        {
            let _admission = self.admission()?;
            if let Some(state) = self.observe_retained(run, true)? {
                return Ok(state);
            }
        }
        self.tree(run)
    }

    /// Release the proof only after the consumer finished cleaning an ended tree.
    pub fn acknowledge_tree(&self, run: &RunId) -> Result<()> {
        let _admission = self.admission()?;
        let Some((path, witness)) = self.retention(run)? else {
            return Ok(());
        };
        let active = self.lease_path(run);
        self.check_retirement(run, &witness, &active)?;
        super::entries::remove(&path)
    }

    fn check_retirement(&self, run: &RunId, witness: &Witness, active: &Path) -> Result<()> {
        if witness.retired && matches!(self.lease_liveness(active), Liveness::Gone) {
            return Ok(());
        }
        let lease = self.read_lease(active)?;
        if lease.is_some_and(|lease| lease.ticket.registration() == witness.registration)
            && self.lease_liveness(active) == Liveness::Dead
        {
            return Ok(());
        }
        let archived = self.dir("retired").join(format!("{run}.json"));
        if matches!(self.lease_liveness(active), Liveness::Gone)
            && self
                .read_lease(&archived)?
                .is_some_and(|lease| lease.ticket.registration() == witness.registration)
        {
            return Ok(());
        }
        Err(unknown(
            run,
            "the retained tree has not been proved retired",
        ))
    }

    pub(super) fn retain_retirement(&self, active: &Path) -> Result<()> {
        let Some(run) = active
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| RunId::new(name).ok())
        else {
            return Err(io(
                active,
                "retained",
                &std::io::Error::other("the lease has no valid ID"),
            ));
        };
        let Some((path, mut witness)) = self.retention(&run)? else {
            return Ok(());
        };
        self.check_retirement(&run, &witness, active)?;
        witness.retired = true;
        save(&path, &witness)
    }

    /// Read the exact retained registration, including when a newer lease reused the name.
    pub(crate) fn retained_state(&self, run: &RunId) -> Result<Option<TreeState>> {
        self.observe_retained(run, false)
    }

    fn observe_retained(&self, run: &RunId, persist: bool) -> Result<Option<TreeState>> {
        let Some((path, mut witness)) = self.retention(run)? else {
            return Ok(None);
        };
        let active = self.lease_path(run);
        if let Some(lease) = self.read_lease(&active)? {
            if lease.ticket.registration() != witness.registration {
                return Ok(Some(TreeState::Unknown));
            }
            match self.lease_liveness(&active) {
                Liveness::Alive => return Ok(Some(TreeState::Running)),
                Liveness::Dead => {}
                _ => return Ok(Some(TreeState::Unknown)),
            }
        }
        if self.check_retirement(run, &witness, &active).is_err() {
            return Ok(Some(TreeState::Unknown));
        }
        if persist && !witness.retired {
            witness.retired = true;
            save(&path, &witness)?;
        }
        Ok(Some(TreeState::Exited))
    }

    /// Cutover may discard the normal names of ended leases. Commit their proofs first.
    pub(super) fn retention_ready_for_cutover(&self) -> Result<bool> {
        let dir = self.retention_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => {
                check_dir(&dir)?;
                entries
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(io(&dir, "read", &error)),
        };
        for entry in entries {
            let path = entry.map_err(|error| io(&dir, "read", &error))?.path();
            if !super::entries::is_json(&path) {
                continue;
            }
            let run = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| RunId::new(name).ok());
            let Some(run) = run else { return Ok(false) };
            if self.observe_retained(&run, true)? != Some(TreeState::Exited) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn retention_dir(&self) -> PathBuf {
        self.shared_root().join(".retained-trees")
    }

    fn retention(&self, run: &RunId) -> Result<Option<(PathBuf, Witness)>> {
        self.check_pinned()?;
        let dir = self.retention_dir();
        match std::fs::symlink_metadata(&dir) {
            Ok(_) => check_dir(&dir)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(&dir, "read", &e)),
        }
        let path = dir.join(format!("{run}.json"));
        let Some(bytes) = super::read_small(&path)? else {
            return Ok(None);
        };
        let witness: Witness =
            serde_json::from_slice(&bytes).map_err(|error| io(&path, "read", &error.into()))?;
        if witness.registration.run != *run {
            return Err(unknown(
                run,
                "the retained witness names a different registration",
            ));
        }
        Ok(Some((path, witness)))
    }
}

fn save(path: &Path, witness: &Witness) -> Result<()> {
    let bytes = serde_json::to_vec(witness).map_err(|error| io(path, "written", &error.into()))?;
    match atomic::write(path, &bytes)? {
        Written::Durable => Ok(()),
        Written::DurabilityUnknown(error) => Err(io(path, "flushed", &error)),
    }
}
