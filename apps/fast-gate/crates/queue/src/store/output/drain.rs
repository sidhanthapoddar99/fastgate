use super::{Generation, OutputCap, Phase, Store};
use crate::model::RunId;
use crate::schedule::Live;
use fast_gate_diag::Result;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// A retention and its funded working room after the producer's physical grant retires.
#[derive(Debug)]
pub(crate) struct OutputDebit {
    pub(crate) project: String,
    pub(crate) checkout: PathBuf,
    pub(crate) readers: BTreeSet<RunId>,
    pub(crate) retained_ram: u64,
    pub(crate) reader_threads: u32,
    pub(crate) reader_memory: u64,
}

impl Store {
    pub(in crate::store) fn output_debits(&self, leases: &[Live]) -> Result<Vec<OutputDebit>> {
        let Some(ledger) = self.jobs().filter(|ledger| ledger.outputs_enabled()) else {
            return Ok(Vec::new());
        };
        Ok(ledger
            .output_records()?
            .into_iter()
            .filter_map(|record| debit(record, leases))
            .collect())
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
        project: allocation.project.clone(),
        checkout: allocation.checkout.clone(),
        readers: record.manifest.consumers,
        retained_ram: retained_ram.saturating_add(record.manifest.provider_ram),
        reader_threads: record.manifest.reader.threads.get(),
        reader_memory: record.manifest.reader.memory.get(),
    };
    if matches!(record.phase, Phase::Removing { .. }) {
        debit.reader_threads = 0;
        debit.reader_memory = 0;
    }
    for reader in leases
        .iter()
        .filter(|live| debit.readers.contains(live.lease.run()))
    {
        debit.reader_threads = debit
            .reader_threads
            .saturating_sub(reader.lease.grant.threads);
        debit.reader_memory = debit.reader_memory.saturating_sub(reader.charged());
    }
    Some(debit)
}
