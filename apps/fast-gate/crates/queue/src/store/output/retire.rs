use super::{Generation, GenerationId, JobLedger, Move, Phase, Removal, Store, backing, refused};
use crate::jobs::lifecycle::{Job, Verdict};
use crate::model::{Registration, boot_ms};
use crate::store::{Admission, Liveness, boot_id, entries, io};
use fast_gate_diag::Result;

impl JobLedger {
    /// Retire the exact backing after every declared job has a terminal result and no live tree.
    pub fn retire_output(&self, id: &GenerationId) -> Result<()> {
        let store = self.store()?;
        let a = self.admission()?;
        let run = id.producer();
        let mut record = self
            .read_output(run)?
            .filter(|record| record.id == *id)
            .ok_or_else(|| refused(run, "its output claim is missing"))?;
        if matches!(record.phase, Phase::Released) {
            return Ok(());
        }
        self.verify_participants(&a, &store, &record)?;
        if matches!(record.phase, Phase::Declared) {
            return self.move_output(&a, record, Move::Removed);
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
            self.move_output(&a, record, Move::BeginRemove(binding))?;
            record = self
                .read_output(run)?
                .ok_or_else(|| refused(run, "its retirement claim is missing"))?;
        }
        a.release()
            .map_err(|error| io(self.root(), "unlocked", &error))?;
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
        let a = self.admission()?;
        let record = self
            .read_output(run)?
            .filter(|record| record.id == *id)
            .ok_or_else(|| refused(run, "its retirement claim changed"))?;
        if matches!(record.phase, Phase::Released) {
            return Ok(());
        }
        self.move_output(&a, record, Move::Removed)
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
                let a = self.admission()?;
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
                    _ => self.move_output(&a, current, Move::ProviderRemoved(control))?,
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
        let a = self.admission()?;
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
            _ => self.move_output(&a, current, Move::BeginClear(root))?,
        }
        Ok(Removal::Clearing(root))
    }

    fn verify_participants(&self, a: &Admission, store: &Store, record: &Generation) -> Result<()> {
        let id = &record.id;
        let boot = boot_id()?;
        let expired = record.expired(boot, boot_ms());
        let invocation = expired
            .then(|| self.stored_invocation(id.invocation()))
            .transpose()?;
        for run in std::iter::once(id.producer()).chain(&record.manifest.consumers) {
            if let Some(invocation) = &invocation {
                self.settle_member(a, store, invocation, run)?;
            }
            let job = self
                .stored_job(run)?
                .filter(|job| job.invocation() == id.invocation() && job.on_boot(&record.boot))
                .ok_or_else(|| refused(run, "its shared output job could not be verified"))?;
            if !participant_retired(store, a, &job, expired && record.boot == boot)? {
                return Err(refused(run, "its shared output still has a live reference"));
            }
        }
        Ok(())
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

fn participant_retired(store: &Store, a: &Admission, job: &Job, expired: bool) -> Result<bool> {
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
    // A coordinator can still hold an expired ticket. The exact waiter stays unable to grant,
    // and its owner can later read the same durable NotRun result by polling that ticket.
    if expired
        && !job.live()
        && let Some(ticket) = store.read_ticket(run)?
    {
        let result = store.finish_waiting_job(
            a,
            &ticket.registration(),
            "its shared output wait expired",
        )?;
        return Ok(matches!(result.result(), Some(Verdict::NotRun(_))));
    }
    Ok(false)
}
