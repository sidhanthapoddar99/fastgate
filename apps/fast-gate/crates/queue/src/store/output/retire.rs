use super::{GenerationId, JobLedger, Move, Phase, Removal, Store, backing, refused};
use crate::model::Registration;
use crate::store::{Liveness, entries, io};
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
        verify_participants(self, &store, &record)?;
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
                        backing: Removal::Bound(_),
                        ..
                    } => {}
                    _ => self.move_output(&a, current, Move::ProviderRemoved(control))?,
                }
                Ok(Removal::Bound(root))
            }
            binding => Ok(binding),
        }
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

fn lease_and_ticket_gone(store: &Store, run: &crate::RunId) -> bool {
    matches!(
        store.lease_liveness(&store.lease_path(run)),
        Liveness::Gone | Liveness::Dead
    ) && matches!(
        entries::liveness(&store.ticket_path(run)),
        Liveness::Gone | Liveness::Dead
    )
}

fn verify_participants(
    ledger: &JobLedger,
    store: &Store,
    record: &super::Generation,
) -> Result<()> {
    let id = &record.id;
    let run = id.producer();
    for participant in std::iter::once(run).chain(&record.manifest.consumers) {
        let settled = ledger.stored_job(participant)?.is_some_and(|job| {
            job.invocation() == id.invocation()
                && job.on_boot(&record.boot)
                && job.result().is_some()
        });
        if !settled || !lease_and_ticket_gone(store, participant) {
            return Err(refused(
                participant,
                "its shared output still has a live reference",
            ));
        }
    }
    Ok(())
}
