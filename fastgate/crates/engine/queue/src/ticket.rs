//! A request turned into the ticket the queue writes for it: the asking process, the disk policy
//! and the budget the caller may accept, stamped with the time it asked.

use fastgate_base::starter::Starter;
use fastgate_base::time::now_ms;
use fastgate_schedule::model::{Budget, DiskPolicy, FORMAT, Priority, Ticket, WaitingPolicy, Who};
use fastgate_schedule::request::Request;

/// The ticket for `request`, asked by the process `pid` that started at `pid_start`.
pub(crate) fn from_request(
    request: Request,
    (pid, pid_start): (u32, u64),
    boot_id: Option<String>,
    disk: Option<DiskPolicy>,
    budget: &Budget,
) -> Ticket {
    Ticket {
        format: FORMAT,
        overlap: None,
        run: request.run,
        who: Who {
            project: request.project,
            worktree: request.worktree,
            target: request.target,
            class: request.class,
            priority: Priority::Normal,
            pid,
            pid_start,
            boot_id,
            home: None,
            started_by: Starter::of_this_process().clone(),
            fastgate: fastgate_base::version::running().map(str::to_owned),
        },
        ask: request.ask,
        cap: request.cap,
        checkout_cap: request.checkout_cap,
        bounds: Vec::new(),
        disk,
        asked_at_ms: now_ms(),
        seq: 0,
        ledger_root: None,
        registered_tick: crate::clock::boot_ms(),
        expected_ms: request.expected_ms,
        pace: request.pace,
        wider_ms: None,
        builds: request.builds,
        policy: WaitingPolicy {
            shared: None,
            kept: budget.kept(),
            starve_after_ms: budget.starve_after_ms,
        },
        parent: None,
        needs: Vec::new(),
    }
}

/// A suite request for `threads` fixed threads and `memory` bytes, with no caps.
#[cfg(test)]
pub(crate) fn fixture(
    run: fastgate_base::RunId,
    worktree: &std::path::Path,
    project: &str,
    target: &str,
    threads: u32,
    memory: u64,
) -> Request {
    Request {
        worktree: worktree.to_owned(),
        project: project.into(),
        target: target.into(),
        ..Request::fixture(run.as_str(), threads, memory)
    }
}
