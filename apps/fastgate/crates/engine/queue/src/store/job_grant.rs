//! Recover grants left during publication by an older queue.

use super::job_record::refused;
use super::{Liveness, Presence, Store, entries};
use crate::jobs::lifecycle::{Job, Move, OwnedGrant, Phase, Recovery};
use fastgate_base::RunId;
use fastgate_diag::Result;
use std::path::Path;
use std::time::Instant;

impl Store {
    pub(super) fn grant_needs_sync(&self, path: &Path) -> Result<bool> {
        let Some(run) = run_for_lease(path) else {
            return Ok(false);
        };
        Ok(self
            .stored_job(&run)?
            .is_some_and(|job| matches!(job.phase(), Phase::Publishing(_))))
    }

    pub(super) fn recover_uncommitted_grants(&self) {
        let Ok(paths) = entries::list_where(&self.dir("leases"), entries::is_json) else {
            return;
        };
        for path in paths {
            let _ = self.recover_uncommitted_grant(&path);
        }
    }

    pub(super) fn recover_uncommitted_grant(&self, path: &Path) -> Result<()> {
        let Some(run) = run_for_lease(path) else {
            return Ok(());
        };
        let Some(job) = self.stored_job(&run)? else {
            return Ok(());
        };
        let Phase::Publishing(grant) = job.phase() else {
            return Ok(());
        };
        let registration = grant.registration.clone();
        let check = || self.has_pristine_grant(path, &job, grant);
        if !check()? {
            return Ok(());
        }
        let end = super::staged::deadline();
        self.sync_grant_dirs(end)?;
        self.move_staged_job(
            job.clone(),
            Move::Recover(&registration, Recovery::UnpublishedLaunch),
            |_| {
                if !check()? {
                    return Err(refused(
                        &run,
                        "its interrupted grant changed during verification",
                    ));
                }
                Ok(())
            },
        )?;
        Ok(())
    }

    fn sync_grant_dirs(&self, end: Instant) -> Result<()> {
        let leases = self.entry_dir("leases")?;
        super::staged::sync(&leases, &self.dir("leases"), end)?;
        let root = self.entry_dir("")?;
        super::staged::sync(&root, self.root(), end)
    }

    fn has_pristine_grant(&self, path: &Path, job: &Job, grant: &OwnedGrant) -> Result<bool> {
        let registration = &grant.registration;
        Ok(entries::liveness(path) == Liveness::Dead
            && self.read_lease(path)?.is_some_and(|lease| {
                lease.ticket.registration() == *registration && lease.grant == grant.grant
            })
            && self
                .launch_record(&registration.run)?
                .is_some_and(|record| {
                    record.pristine_for(registration)
                        && record
                            .boot_id
                            .as_deref()
                            .is_some_and(|boot| job.on_boot(boot))
                })
            && self.presence_of(path) == Presence::Absent)
    }
}

fn run_for_lease(path: &Path) -> Option<RunId> {
    RunId::new(path.file_stem()?.to_str()?).ok()
}
