//! What a gate cost, for the store: its whole time and each of its steps and targets.

use super::{Kept, RUNGS, Report, Row, Status};
use crate::runview::costs::{self, Costs, Origin, Rung, Stages};
use fastgate_analytics::outcome;
use serde_json::{Value, json};
use std::time::Duration;

impl Report {
    /// The worker has started, so the stages are whole only once its own arrive.
    pub(in crate::commands::gate) fn await_stages(&mut self) {
        self.lost_stages = Some("the gate's worker did not finish its report");
    }

    /// The gate's costs, or `None` outside a project and when it had nothing to check. `waits` is
    /// what held it in the queue.
    pub(in crate::commands::gate) fn costs(&mut self, waits: Value) -> Option<Costs> {
        let exit = self.exit();
        let failed = !matches!(exit, 0 | 130);
        let origin = self
            .origin
            .take()
            .or_else(|| failed.then(Origin::here).flatten())?;
        let now_ms = fastgate_base::trace::elapsed_ms();
        let whole = Duration::from_secs_f64(now_ms / 1000.0);
        let stages =
            Stages::new(fastgate_base::trace::snapshot(), now_ms, whole).without(self.lost_stages);
        let report = json!({
            "lease": self.lease,
            "diagnostics": self.diagnostics,
            "admission_waits": waits,
            "log": {"report": self.kept.as_ref().and_then(Kept::report)},
        });
        let rungs: Vec<Rung<'_>> = RUNGS
            .iter()
            .zip(&self.rungs)
            .filter_map(|(name, row)| settled(name, row))
            .collect();
        let mut costs = costs::of("gate", origin, &report, &rungs, (&stages, whole, exit))?;
        self.short_id.clone_from(&costs.command.short_id);
        costs.held.clone_from(&self.insights);
        Some(costs)
    }
}

fn settled<'a>(name: &'a str, row: &'a Row) -> Option<Rung<'a>> {
    let status = match row.status {
        Status::Passed => outcome::PASSED,
        Status::Failed => outcome::FAILED,
        Status::CouldNotRun | Status::Interrupted => outcome::NOT_RUN,
        Status::NoWork | Status::NotRun => return None,
    };
    Some(Rung {
        name,
        status,
        elapsed: Duration::from_millis(row.elapsed_ms?),
        details: row.details.as_ref()?,
        writes: row
            .write_bytes
            .map(|bytes| (bytes, "getrusage".to_owned()))
            .ok_or_else(|| "this system did not count what the step wrote".into()),
    })
}
