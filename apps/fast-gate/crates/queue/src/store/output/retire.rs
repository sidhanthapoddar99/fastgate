use super::{Generation, GenerationId, JobLedger, Move, Phase, Removal, Store, backing, refused};
use crate::jobs::lifecycle::{Job, Move as JobMove, Phase as JobPhase, Verdict};
use crate::model::{Registration, boot_ms};
use crate::store::{Liveness, boot_id, entries, io};
use fast_gate_diag::Result;

impl JobLedger {
    /// Retire the exact backing after every declared job has a terminal result and no live tree.
    pub fn retire_output(&self, id: &GenerationId) -> Result<()> {
        let store = self.store()?;
        let run = id.producer();
        let mut record = self
            .read_output(run)?
            .filter(|record| record.id == *id)
            .ok_or_else(|| refused(run, "its output claim is missing"))?;
        if matches!(record.phase, Phase::Released) {
            return Ok(());
        }
        self.settle_expired_waiters(&store, &record)?;
        let a = self.admission()?;
        self.verify_participants(&store, &record)?;
        a.release()
            .map_err(|error| io(self.root(), "unlocked", &error))?;
        if matches!(record.phase, Phase::Declared) {
            return self.move_output(record, Move::Removed);
        }
        if !matches!(record.phase, Phase::Removing { .. }) {
            let binding = match &record.phase {
                Phase::Reserved(_) => Removal::Unbound,
                Phase::Filling { root, .. } | Phase::Measured { root, .. } => Removal::Bound(*root),
                Phase::Protecting { root, control, .. }
                | Phase::Published { root, control, .. } => Removal::Protected {
                    root: *root,
                    control: *control,
                },
                _ => return Err(refused(run, "its output phase could not be retired")),
            };
            self.move_output(record, Move::BeginRemove(binding))?;
            record = self
                .read_output(run)?
                .ok_or_else(|| refused(run, "its retirement claim is missing"))?;
        }
        let Phase::Removing {
            allocation,
            backing: binding,
        } = record.phase
        else {
            return Err(refused(run, "its output retirement is not committed"));
        };
        let binding = self.remove_provider(id, &record.boot, &allocation, binding)?;
        let binding = self.begin_output_clear(id, &record.boot, &allocation, binding)?;
        backing::remove(run, &record.boot, &allocation, binding)?;
        let record = self
            .read_output(run)?
            .filter(|record| record.id == *id)
            .ok_or_else(|| refused(run, "its retirement claim changed"))?;
        if matches!(record.phase, Phase::Released) {
            return Ok(());
        }
        self.move_output(record, Move::Removed)
    }

    fn remove_provider(
        &self,
        id: &GenerationId,
        boot: &str,
        allocation: &super::Allocation,
        binding: Removal,
    ) -> Result<Removal> {
        let run = id.producer();
        match binding {
            Removal::Protected { root, control } => {
                backing::recover_provider(run, boot, allocation, root, control)?;
                let current = self
                    .read_output(run)?
                    .filter(|current| current.id == *id)
                    .ok_or_else(|| refused(run, "its retirement claim changed"))?;
                match current.phase {
                    Phase::Released => return Ok(Removal::Bound(root)),
                    Phase::Removing {
                        backing: Removal::Bound(_) | Removal::Clearing(_),
                        ..
                    } => {}
                    _ => self.move_output(current, Move::ProviderRemoved(control))?,
                }
                Ok(Removal::Bound(root))
            }
            binding => Ok(binding),
        }
    }

    fn begin_output_clear(
        &self,
        id: &GenerationId,
        boot: &str,
        allocation: &super::Allocation,
        binding: Removal,
    ) -> Result<Removal> {
        let Removal::Bound(root) = binding else {
            return Ok(binding);
        };
        let run = id.producer();
        backing::quarantine(run, boot, allocation, root)?;
        let current = self
            .read_output(run)?
            .filter(|current| current.id == *id)
            .ok_or_else(|| refused(run, "its retirement claim changed"))?;
        match current.phase {
            Phase::Released
            | Phase::Removing {
                backing: Removal::Clearing(_),
                ..
            } => {}
            _ => self.move_output(current, Move::BeginClear(root))?,
        }
        Ok(Removal::Clearing(root))
    }

    fn settle_expired_waiters(&self, store: &Store, record: &Generation) -> Result<()> {
        let boot = boot_id()?;
        if record.boot != boot || !record.expired(boot, boot_ms()) {
            return Ok(());
        }
        for run in std::iter::once(record.id.producer()).chain(&record.manifest.consumers) {
            let job = self.participant(record, run)?;
            let check = || unstarted(store, &job);
            if !job.live()
                && matches!(job.phase(), JobPhase::Blocked | JobPhase::Waiting)
                && check()?
            {
                self.move_staged_job(
                    job.clone(),
                    JobMove::Close("its shared output wait expired".into()),
                    |_| {
                        check()?
                            .then_some(())
                            .ok_or_else(|| refused(run, "its expired waiter changed"))
                    },
                )?;
            }
        }
        Ok(())
    }

    fn verify_participants(&self, store: &Store, record: &Generation) -> Result<()> {
        let boot = boot_id()?;
        let expired = record.boot == boot && record.expired(boot, boot_ms());
        for run in std::iter::once(record.id.producer()).chain(&record.manifest.consumers) {
            let job = self.participant(record, run)?;
            if !participant_retired(store, &job, expired)? {
                return Err(refused(run, "its shared output still has a live reference"));
            }
        }
        Ok(())
    }

    fn participant(&self, record: &Generation, run: &crate::RunId) -> Result<Job> {
        self.stored_job(run)?
            .filter(|job| job.invocation() == record.id.invocation() && job.on_boot(&record.boot))
            .ok_or_else(|| refused(run, "its shared output job could not be verified"))
    }

    pub(in crate::store) fn recover_outputs(&self, invocation: Option<&Registration>) {
        if !self.outputs_enabled() {
            return;
        }
        let Ok(records) = self.output_records() else {
            return;
        };
        for record in records {
            if !matches!(record.phase, Phase::Released)
                && invocation.is_none_or(|id| id == record.id.invocation())
            {
                let _ = self.retire_output(&record.id);
            }
        }
    }

    pub(in crate::store) fn holds_outputs(&self, invocation: &Registration) -> Result<bool> {
        if !self.outputs_enabled() {
            return Ok(false);
        }
        Ok(self.output_records()?.iter().any(|record| {
            record.id.invocation() == invocation && !matches!(record.phase, Phase::Released)
        }))
    }
}

fn participant_retired(store: &Store, job: &Job, expired: bool) -> Result<bool> {
    let run = job.id();
    if !matches!(
        store.lease_liveness(&store.lease_path(run)),
        Liveness::Gone | Liveness::Dead
    ) {
        return Ok(false);
    }
    if matches!(
        entries::liveness(&store.ticket_path(run)),
        Liveness::Gone | Liveness::Dead
    ) {
        return Ok(job.result().is_some());
    }
    // A verified expired non-start may still own a ticket. It cannot acquire a physical grant.
    if expired && !job.live() && matches!(job.result(), Some(Verdict::NotRun(_))) {
        return unstarted(store, job);
    }
    Ok(false)
}

fn unstarted(store: &Store, job: &Job) -> Result<bool> {
    let run = job.id();
    Ok(store.read_lease(&store.lease_path(run))?.is_none()
        && store.launch_record(run)?.is_none()
        && store
            .read_ticket(run)?
            .is_none_or(|ticket| ticket.deadline_tick == Some(job.deadline_tick())))
}
