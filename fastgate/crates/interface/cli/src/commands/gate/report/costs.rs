//! What a gate leaves in the store: its whole time, each of its steps and targets, and the times of
//! the runs in it.

use super::{Kept, Report, Row, Status};
use crate::runview::{
    costs::{self, Costs, Origin, Rung, Stages},
    record::History,
    settle::Leaves,
};
use crate::warnings;
use fastgate_analytics::outcome;
use serde_json::{Value, json};
use std::time::Duration;

impl Report {
    /// The worker has started, so the stages are whole only once its own arrive.
    pub(in crate::commands::gate) fn await_stages(&mut self) {
        self.lost_stages = Some("the gate's worker did not finish its report");
    }

    /// What the gate keeps once its answer is out: nothing outside a project. `waits` is what held
    /// it in the queue.
    pub(in crate::commands::gate) fn leaves(&mut self, waits: Value) -> Leaves {
        let Some(origin) = Origin::of_ended(self.origin.take(), self.exit()) else {
            return Leaves::default();
        };
        self.place = Some(warnings::Place::of(&origin));
        let rows = std::mem::take(&mut self.pending_timings);
        let history = (!rows.is_empty()).then(|| History {
            home: origin.home.clone(),
            project: origin.project.clone(),
            root: origin.root.clone(),
            rows,
        });
        let seen = self.seen();
        let costs = self.costs(origin, waits);
        Leaves {
            history,
            costs,
            warned: None,
            seen,
        }
    }

    /// The gate's costs, or `None` when it had nothing to check.
    fn costs(&self, origin: Origin, waits: Value) -> Option<Costs> {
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
        let rungs: Vec<Rung<'_>> = self.rungs.iter().filter_map(settled).collect();
        let ended = (&stages, whole, self.exit());
        costs::of("gate", origin, &report, &rungs, ended)
    }
}

fn settled(row: &Row) -> Option<Rung<'_>> {
    let status = match row.status {
        Status::Passed => outcome::PASSED,
        Status::Failed => outcome::FAILED,
        Status::CouldNotRun | Status::Interrupted => outcome::NOT_RUN,
        Status::NoWork | Status::NotRun => return None,
    };
    Some(Rung {
        name: row.step.name(),
        status,
        elapsed: Duration::from_millis(row.elapsed_ms?),
        details: row.details.as_ref()?,
        writes: row
            .write_bytes
            .map(|bytes| (bytes, "getrusage".to_owned()))
            .ok_or_else(|| "this system did not count what the step wrote".into()),
    })
}
