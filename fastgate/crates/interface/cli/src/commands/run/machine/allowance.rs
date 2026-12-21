//! How much of a run's grant its builds and test processes share.

use super::is_gate;
use crate::frame::worker::{BuildFolder, WorkerPlan};
use fastgate_queue::lease::Lease;
use fastgate_run::machine::Allowance;
use fastgate_workspace::config::Loaded;

/// The memory the run's builds and test processes share: what its builds' folder and its services
/// leave of its grant. A gate, or a run with services, whose share holds no compiler job or no case
/// stops before it starts one. Any other run may have a cap below that size and still pass, because
/// a small build takes less than the size it is charged, so it counts as one compiler job and runs
/// under its own hard limit. `copies` are the bytes of services inside the run's own grant.
pub(super) fn allowance(lease: &Lease, builds: &BuildFolder, copies: u64) -> Allowance {
    let memory = builds.leaves(lease.runner_memory());
    let whole = is_gate(lease) || lease.external_memory() > 0;
    left(memory, copies, whole, lease.threads())
}

/// What `memory` leaves after `copies` for the builds and cases of a run on `threads` threads.
/// `whole` says that each of them always counts at its whole size.
fn left(memory: u64, copies: u64, whole: bool, threads: u32) -> Allowance {
    let memory = memory.saturating_sub(copies);
    if whole || copies > 0 {
        return Allowance { memory, most: None };
    }
    let memory = memory.max(fastgate_lang_rust::jobs::JOB_BYTES);
    let most = Some(memory / u64::from(threads.max(1)));
    Allowance { memory, most }
}

/// What the services that the run starts for `targets` take of its own grant. That is none where
/// their memory is split off the grant, as [`Lease::external_memory`] says.
pub(super) fn shared_copies(
    lease: &Lease,
    plan: Option<&WorkerPlan>,
    loaded: &Loaded,
    targets: &[String],
) -> u64 {
    if !fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        return 0;
    }
    if let Some(work) = plan.and_then(WorkerPlan::databases) {
        return work.resources;
    }
    // The run reserved this same amount before it started. If it cannot be read again, nothing is
    // left for a build or a case, and each says so.
    crate::commands::resources::funding::Budget::selected(loaded, targets, None)
        .and_then(|budget| budget.fit(lease.memory()))
        .unwrap_or_else(|_| lease.memory())
}

/// Services inside the run's own grant leave less of it, once, and then nothing is stretched.
#[cfg(test)]
#[test]
fn services_in_the_runs_own_grant_count_once() {
    const GIB: u64 = 1 << 30;
    let all = |memory, copies, whole| {
        let left = left(memory, copies, whole, 8);
        (left.memory, left.most)
    };
    assert_eq!(all(16 * GIB, 0, false), (16 * GIB, Some(2 * GIB)));
    assert_eq!(all(GIB, 0, false), (2 * GIB, Some(GIB / 4)));
    assert_eq!(all(16 * GIB, 0, true), (16 * GIB, None));
    assert_eq!(all(16 * GIB, 6 * GIB, false), (10 * GIB, None));
    assert_eq!(all(4 * GIB, 6 * GIB, false), (0, None));
}
