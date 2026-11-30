use super::{Generation, Phase, Store, refused};
use crate::admit::Request;
use crate::jobs::lifecycle::Job;
use crate::jobs::output::{JobOutputs, OutputCap};
use crate::model::LockMode;
use fast_gate_diag::Result;

impl Store {
    pub(crate) fn apply_output_request(
        &self,
        request: &mut Request,
        job: &Job,
        uses: JobOutputs<'_>,
    ) -> Result<()> {
        let records = match self.jobs() {
            Some(ledger) if ledger.outputs_enabled() => ledger.output_records()?,
            _ => Vec::new(),
        };
        let mut producer = None;
        let mut reads = Vec::new();
        for record in &records {
            if record.id.invocation() != job.invocation() {
                continue;
            }
            if record.id.producer() == job.id() {
                producer = Some(record);
            }
            if record.manifest.consumers.contains(job.id()) {
                reads.push(record);
            }
        }
        let actual_producer = producer.map(|record| &record.id);
        if actual_producer != uses.produces
            || reads.len() != uses.reads.len()
            || reads.iter().any(|record| !uses.reads.contains(&record.id))
        {
            return Err(refused(
                job.id(),
                "the request's output generations do not match its frozen job",
            ));
        }
        // The funded remainder must cover the full cap of its exact reader.
        if producer.is_some() || !reads.is_empty() {
            request.ask.memory_request = None;
        }
        if let Some(record) = producer {
            reserve_for_producer(request, record)?;
        }
        for record in reads {
            check_reader(request, record)?;
        }
        Ok(())
    }
}

fn reserve_for_producer(request: &mut Request, record: &Generation) -> Result<()> {
    if !matches!(record.phase, Phase::Declared) {
        return Err(refused(
            &request.run,
            "the output generation already has a producer grant",
        ));
    }
    let out_memory = match record.manifest.cap {
        OutputCap::Ram { bytes } => bytes.get(),
        OutputCap::Disk { .. } => 0,
    };
    let reader = &record.manifest.reader;
    let too_much = || {
        refused(
            &request.run,
            "the reserved reader room exceeds the queue's capacity format",
        )
    };
    request.ask.memory = request
        .ask
        .memory
        .checked_add(out_memory)
        .and_then(|value| value.checked_add(reader.memory.get()))
        .and_then(|value| value.checked_add(record.manifest.provider_ram))
        .ok_or_else(too_much)?;
    request.ask.threads_min = request
        .ask
        .threads_min
        .checked_add(reader.threads.get())
        .ok_or_else(too_much)?;
    for (name, mode) in &reader.locks {
        let claim = request.ask.locks.entry(name.clone()).or_insert(*mode);
        if *mode == LockMode::Exclusive {
            *claim = *mode;
        }
    }
    request.ask.threads_max = request
        .ask
        .threads_max
        .checked_add(reader.threads.get())
        .ok_or_else(too_much)?;
    Ok(())
}

fn check_reader(request: &Request, record: &Generation) -> Result<()> {
    if !matches!(record.phase, Phase::Published { .. }) {
        return Err(refused(
            &request.run,
            "a required shared output has no published view",
        ));
    }
    let room = &record.manifest.reader;
    if request.ask.memory > room.memory.get()
        || request.ask.threads_min > room.threads.get()
        || request.ask.alone
        || !request.ask.slots.is_empty()
        || request.ask.locks.iter().any(|(name, mode)| {
            !room
                .locks
                .get(name)
                .is_some_and(|held| held == mode || *held == LockMode::Exclusive)
        })
    {
        return Err(refused(
            &request.run,
            "its CPU, memory or claims exceed the funded reader room",
        ));
    }
    Ok(())
}
