//! Size standalone check grants from comparable executions of every selected unit.

use super::{pick::Pick, worker::report::Evidence};
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::{
    Finished, Lease, Queue,
    history::{MeasuredRun, WorkloadHistory},
};
use fastgate_schedule::Request;
use fastgate_workspace::config::Loaded;
use sha2::{Digest, Sha256};

pub(super) struct Forecast {
    history: WorkloadHistory,
    width: u32,
}

impl Forecast {
    pub(super) fn load(
        queue: &Queue,
        req: &mut Request,
        loaded: &Loaded,
        pick: &Pick,
    ) -> Result<Option<Self>, Failure> {
        if queue.child_memory_budget().is_some() || !exact_peaks(queue.scopes) {
            return Ok(None);
        }
        let (threads, _) = queue.stable_capacity(req)?;
        let width = threads.min(req.ask.threads_max);
        let key = key(loaded, pick, width)?;
        let history = queue.store.workload_for(req, &key)?;
        Ok(Some(Self { history, width }))
    }

    pub(super) fn observe(
        self,
        lease: &Lease,
        finished: &Finished,
        receipt: &Evidence,
        success_exit: i32,
    ) -> Option<Pending> {
        if !receipt.fresh_work
            || receipt.live.is_empty()
            || !lease.has_owned_scope()
            || lease.threads() != self.width
        {
            return None;
        }
        Some(Pending {
            history: self.history,
            run: MeasuredRun::exited_with(finished, success_exit)?,
        })
    }
}

/// Whether this host measures each run's exact memory peak, which a forecast learns from.
fn exact_peaks(scopes: bool) -> bool {
    use fastgate_exec::capabilities::Measure;
    let declared = fastgate_exec::isolation::host::declared(scopes);
    matches!(declared.peak, (Measure::Exact, _))
}

fn key(loaded: &Loaded, pick: &Pick, width: u32) -> Result<String, Failure> {
    let settings: Vec<_> = pick
        .units
        .iter()
        .map(|unit| loaded.project.target.get(&unit.name))
        .collect();
    // File counts separate tiny edits from full scans without tying estimates to file identities.
    let scale = |count: usize| count.max(1).ilog2();
    let config = serde_json::to_vec(&(
        loaded.root.as_os_str().as_encoded_bytes(),
        pick.kind,
        &loaded.project.general.tier,
        &loaded.project.test,
        &pick.units,
        settings,
        scale(pick.paths.len()),
        scale(pick.files.len()),
        width,
    ))
    .map_err(|error| Diagnostic::error(&code::COMMAND_NOT_RUN, error.to_string()))?;
    let digest = Sha256::digest(config);
    let hash = fastgate_base::hex::encode(digest);
    Ok(format!("native-check-v2:{}:{hash}", pick.kind.name()))
}

pub(super) struct Pending {
    history: WorkloadHistory,
    run: MeasuredRun,
}

impl Pending {
    pub(super) fn record(self) -> Option<Diagnostic> {
        self.history
            .record_pass(self.run)
            .err()
            .map(|why| warning(*why))
    }
}

fn warning(error: Diagnostic) -> Diagnostic {
    Diagnostic::warning(&code::NOT_MEASURED, error.cause)
}
