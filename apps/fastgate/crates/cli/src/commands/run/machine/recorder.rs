//! Size the optional Rust recorder through its queue grant and separate history.

use super::{FIRST_MEMORY, FIXTURE_MEMORY, fixture_memory};
use fastgate_queue::{Lease, Queue, Request, Store, history::RecorderBudget};
use std::path::PathBuf;

pub(super) struct RecorderHistory {
    store: Store,
    project: String,
    checkout: PathBuf,
}

impl RecorderHistory {
    pub(super) fn new(lease: &Lease) -> Self {
        let who = &lease.record().ticket.who;
        Self {
            store: lease.store().clone(),
            project: who.project.clone(),
            checkout: who.worktree.clone(),
        }
    }

    pub(super) fn budget(&self, target: &str) -> Option<RecorderBudget> {
        self.store
            .recorder_budget(&self.project, &self.checkout, target)
            .ok()
    }
}

pub(in crate::commands::run) fn rust_recorder_grant(
    queue: &Queue,
    request: &Request,
    target: &str,
) -> u64 {
    let ordinary = fixture_memory(queue, FIXTURE_MEMORY, FIRST_MEMORY).max(request.ask.memory);
    queue
        .store
        .recorder_budget(&request.project, &request.worktree, target)
        .map_or_else(
            |_| fastgate_queue::history::cold_recorder_grant(ordinary),
            |budget| budget.preferred_grant(ordinary),
        )
}

pub(super) fn fund_rust_recorder(queue: &Queue, request: &mut Request, target: &str) {
    if let Ok((_, ceiling)) = queue.stable_capacity(request) {
        let grant = rust_recorder_grant(queue, request, target).min(ceiling);
        // If the optional reservation fails, the worker can still run the ordinary suite.
        let _ = queue.raise_memory_from_history(request, grant);
    }
}
