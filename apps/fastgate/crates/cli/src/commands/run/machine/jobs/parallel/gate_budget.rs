//! Share a native gate's verified grant among the selected jobs.

use super::{Batch, Draft, Driver, Failure, JobId, Request, State};
use crate::commands::run::machine::is_rust;
use fastgate_queue::Ask;
use std::collections::BTreeMap;

pub(super) struct Threads {
    width: u32,
    pub(super) claims: BTreeMap<JobId, u32>,
}

pub(super) fn fund(
    driver: &Driver<'_, '_, '_>,
    drafts: &mut BTreeMap<JobId, (Request, Draft)>,
) -> Result<Option<Threads>, Failure> {
    if driver.work.worker_command.is_none() {
        return Ok(None);
    }
    let (threads, memory) = driver.queue.gate_child_budget()?;
    let runs = &driver.work.loaded.config.runs;
    let mut rust_requests = Vec::new();
    let mut sibling_memory = 0u64;
    let mut committed_memory = 0u64;
    for (request, draft) in drafts.values_mut() {
        let name = draft.plan.part.as_ref().unwrap_or(&draft.plan.target);
        committed_memory = committed_memory.saturating_add(request.ask.memory);
        if draft.plan.staging.is_none() && is_rust(&runs[name].kind) {
            rust_requests.push(request);
        } else {
            sibling_memory = sibling_memory.saturating_add(request.ask.memory);
        }
    }
    if !rust_requests.is_empty() {
        // The queue charges both live usage and outstanding grants. Keep extra room for peers
        // that begin using memory while this batch is still starting.
        let start_margin = sibling_memory / 8;
        let spare = memory.saturating_sub(committed_memory.saturating_add(start_margin));
        let share = spare / rust_requests.len() as u64;
        for request in rust_requests {
            request.ask.memory += share;
        }
    }
    Ok(Some(Threads {
        width: threads,
        claims: BTreeMap::new(),
    }))
}

pub(super) fn spare_threads(batch: &Batch) -> Option<u32> {
    let threads = batch.gate_threads.as_ref()?;
    let committed = batch
        .frozen
        .iter()
        .filter(|(id, _)| batch.graph.state(id) == Some(State::Ready))
        .map(|(_, (request, _))| request.ask.threads_min)
        .chain(threads.claims.values().copied())
        .fold(0u32, u32::saturating_add);
    Some(threads.width.saturating_sub(committed))
}

pub(super) fn reserve_siblings(ask: &mut Ask, spare: &mut u32) {
    let extra = (*spare).min(ask.threads_max.saturating_sub(ask.threads_min));
    ask.threads_max = ask.threads_min + extra;
    *spare -= extra;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_flexible_leaves_only_spend_the_grants_spare_threads_once() {
        let mut first = Ask {
            threads_min: 1,
            threads_max: 8,
            memory: 512 << 20,
            temp: None,
            slots: BTreeMap::new(),
            locks: BTreeMap::new(),
            alone: false,
        };
        let mut second = first.clone();
        // A four-thread gate has already reserved one minimum each for these leaves and a peer.
        let mut spare = 1;
        reserve_siblings(&mut first, &mut spare);
        reserve_siblings(&mut second, &mut spare);
        assert_eq!((first.threads_max, second.threads_max, spare), (2, 1, 0));
    }
}
