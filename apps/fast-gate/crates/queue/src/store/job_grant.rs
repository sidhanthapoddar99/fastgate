//! Flush the immutable grant records while no admission lock is held.

use super::activation::encode;
use super::job_record::{PreparedJob, refused};
use super::staged::{Installed, Prepared};
use super::turns::PreparedTurn;
use super::{Admission, LaunchRecord, LeaseFile, Liveness, Presence, Store, entries, io};
use crate::jobs::lifecycle::{Job, Move, OwnedGrant, Phase, Recovery};
use crate::model::{Lease, RunId};
use fast_gate_diag::Result;
use std::path::Path;
use std::time::Instant;

pub(crate) struct PreparedGrant {
    lease: Prepared,
    launch: Prepared,
    intent: PreparedJob,
    admitted: PreparedJob,
    turn: Option<PreparedTurn>,
}

pub(crate) struct CommittedGrant {
    lease: Installed,
    intent: Installed,
    admitted: PreparedJob,
}

#[cfg(test)]
impl CommittedGrant {
    /// Model a lost starter's lock even if another test is between fork and exec.
    pub(super) fn release(self) -> std::io::Result<()> {
        self.lease
            .lock
            .expect("a staged lease is locked")
            .unlock()
            .map(drop)
    }
}

impl Store {
    pub(crate) fn stage_grant(
        &self,
        record: &Lease,
        job: &Job,
        end: Instant,
    ) -> Result<PreparedGrant> {
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(record.run(), "the ledger is missing"))?;
        let grant = OwnedGrant {
            registration: record.ticket.registration(),
            grant: record.grant,
        };
        let path = self.lease_path(record.run());
        let lease = Prepared::new(path.clone(), encode(&path, record)?, end, true)?;
        let launch = LaunchRecord::for_ticket(&record.ticket);
        let launch = self.stage_launch(record.run(), &launch, end)?;
        let intent = ledger.stage_job(job.clone(), Move::PrepareGrant(grant.clone()), end)?;
        let admitted = ledger.stage_job(intent.next.clone(), Move::Grant(&grant), end)?;
        let turn = (!record.ticket.ask.claims_only())
            .then(|| self.stage_turn(&record.ticket.who.project, end))
            .transpose()?;
        Ok(PreparedGrant {
            lease,
            launch,
            intent,
            admitted,
            turn,
        })
    }

    pub(crate) fn matches_staged_grant(&self, prepared: &PreparedGrant) -> Result<bool> {
        prepared
            .turn
            .as_ref()
            .map_or(Ok(true), |turn| self.matches_turn(turn))
    }

    pub(crate) fn install_grant(
        &self,
        a: &Admission,
        prepared: PreparedGrant,
    ) -> Result<CommittedGrant> {
        let run = prepared.intent.previous.id();
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the ledger is missing"))?;
        let pinned = self.pinned("leases");
        prepared.lease.check_parent(pinned)?;
        prepared.launch.check_parent(pinned)?;
        // Intent is visible before physical ownership. Only this exact grant may finish it.
        let (_, intent) = ledger.commit_job(a, prepared.intent)?;
        prepared.launch.install(false)?;
        let lease = prepared.lease.install(false)?;
        if let Some(turn) = prepared.turn {
            self.install_turn(turn)?;
        }
        Ok(CommittedGrant {
            lease,
            intent,
            admitted: prepared.admitted,
        })
    }

    pub(crate) fn finish_grant(
        &self,
        run: &RunId,
        committed: CommittedGrant,
        end: Instant,
    ) -> Result<LeaseFile> {
        let CommittedGrant {
            lease,
            intent,
            admitted,
        } = committed;
        lease.sync()?; // Both the lease and launch rename share this pinned directory.
        intent.sync()?; // The job intent and project turn share this directory.
        let a = self.admission_until(end)?;
        let ledger = self
            .jobs()
            .ok_or_else(|| refused(run, "the ledger is missing"))?;
        ledger.require_open(&a, admitted.previous.invocation())?;
        let registration = &admitted
            .previous
            .publishing_or_granted()
            .expect("a prepared admission follows its exact publishing intent")
            .registration;
        self.registered_launch(registration)?;
        if self.cancelled(registration)? {
            return Err(refused(run, "its grant was cancelled during publication"));
        }
        let (_, granted) = ledger.commit_job(&a, admitted)?;
        a.release()
            .map_err(|e| io(self.root(), "unlocked after grant", &e))?;
        granted.sync()?;
        Ok(LeaseFile {
            path: self.lease_path(run),
            file: lease.lock.expect("a staged lease is locked"),
        })
    }

    pub(super) fn grant_needs_sync(&self, path: &Path) -> Result<bool> {
        let Some(run) = run_for_lease(path) else {
            return Ok(false);
        };
        let Some(ledger) = self.jobs() else {
            return Ok(false);
        };
        Ok(ledger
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

    fn recover_uncommitted_grant(&self, path: &Path) -> Result<()> {
        let Some(run) = run_for_lease(path) else {
            return Ok(());
        };
        let Some(ledger) = self.jobs() else {
            return Ok(());
        };
        let Some(job) = ledger.stored_job(&run)? else {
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
        ledger.move_staged_job(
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
