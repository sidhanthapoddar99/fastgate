use super::{Generation, GenerationId, OutputCap, Phase, Store, boot_id};
use crate::model::{LockMode, Registration, RunId, boot_ms};
use crate::schedule::Live;
use fast_gate_diag::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// A retention and its funded working room after the producer's physical grant retires.
#[derive(Debug)]
pub(crate) struct OutputDebit {
    pub(crate) generation: GenerationId,
    pub(crate) producer: Option<Registration>,
    pub(crate) parent: Option<Registration>,
    pub(crate) project: String,
    pub(crate) checkout: PathBuf,
    pub(crate) readers: BTreeSet<RunId>,
    pub(crate) retained_ram: u64,
    pub(crate) reader_threads: u32,
    pub(crate) reader_memory: u64,
    pub(crate) reader_locks: BTreeMap<String, LockMode>,
}

impl Store {
    pub(in crate::store) fn output_debits(
        &self,
        leases: &[Live],
    ) -> Result<(Vec<OutputDebit>, bool)> {
        let Some(ledger) = self.jobs().filter(|ledger| ledger.outputs_enabled()) else {
            return Ok((Vec::new(), false));
        };
        let boot = boot_id()?;
        let now = boot_ms();
        let mut recovery_due = false;
        let mut debits = Vec::new();
        for record in ledger.output_records()? {
            if !matches!(record.phase, Phase::Released) && !recovery_due {
                recovery_due = record.expired(boot, now)
                    || matches!(record.phase, Phase::Removing { .. })
                    || ledger
                        .stored_invocation(record.id.invocation())
                        .and_then(|invocation| ledger.needs_recovery(&invocation))
                        .unwrap_or(false);
            }
            debits.extend(debit(record, leases));
        }
        Ok((debits, recovery_due))
    }
}

fn debit(record: Generation, leases: &[Live]) -> Option<OutputDebit> {
    let allocation = match &record.phase {
        Phase::Declared | Phase::Released => return None,
        Phase::Reserved(allocation)
        | Phase::Filling { allocation, .. }
        | Phase::Measured { allocation, .. }
        | Phase::Protecting { allocation, .. }
        | Phase::Published { allocation, .. }
        | Phase::Removing { allocation, .. } => allocation,
    };
    if leases
        .iter()
        .any(|live| live.lease.ticket.registration() == allocation.producer)
    {
        // The same physical producer grant includes all of these bytes and threads.
        return None;
    }
    let retained_ram = match record.manifest.cap {
        OutputCap::Ram { bytes } => bytes.get(),
        OutputCap::Disk { .. } => 0,
    };
    let mut debit = OutputDebit {
        generation: record.id,
        producer: Some(allocation.producer.clone()),
        parent: allocation.grant_parent.clone(),
        project: allocation.project.clone(),
        checkout: allocation.checkout.clone(),
        readers: record.manifest.consumers,
        retained_ram: retained_ram.saturating_add(record.manifest.provider_ram),
        reader_threads: record.manifest.reader.threads.get(),
        reader_memory: record.manifest.reader.memory.get(),
        reader_locks: record.manifest.reader.locks,
    };
    if matches!(record.phase, Phase::Removing { .. }) {
        debit.reader_threads = 0;
        debit.reader_memory = 0;
        debit.reader_locks.clear();
    }
    debit.account_readers(leases);
    Some(debit)
}

impl OutputDebit {
    pub(crate) fn account_readers(&mut self, leases: &[Live]) {
        for reader in leases.iter().filter(|live| {
            live.lease.ticket.output_bindings.reads.first() == Some(&self.generation)
                && live.lease.ticket.allocation_parent() == self.parent.as_ref()
        }) {
            self.reader_threads = self
                .reader_threads
                .saturating_sub(reader.lease.grant.threads);
            self.reader_memory = self.reader_memory.saturating_sub(reader.charged());
        }
    }
}
