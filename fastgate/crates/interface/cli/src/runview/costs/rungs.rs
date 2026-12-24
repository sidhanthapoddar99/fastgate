//! The steps of a gate beside its tests: lint, typecheck and check, each counted as one target.

use super::Stages;
use fastgate_analytics::commands::{Held, Measured, Phases, TargetCost, Waits};
use serde_json::Value;
use std::time::Duration;

/// The name of the gate's step that holds a run's own report.
const TESTS: &str = "test";

/// One settled step of a gate.
pub(crate) struct Rung<'a> {
    pub name: &'a str,
    /// `passed`, `failed` or `not_run`; a step that did nothing is left out by the caller.
    pub status: &'static str,
    pub elapsed: Duration,
    pub details: &'a Value,
    /// The bytes its processes wrote and the counter that says so.
    pub writes: Measured<(u64, String)>,
}

/// The tests' own report.
pub(super) fn tests<'a>(rungs: &[Rung<'a>]) -> Option<&'a Value> {
    let rung = rungs.iter().find(|rung| rung.name == TESTS)?;
    Some(rung.details)
}

/// The steps that are not tests.
pub(super) fn checks<'a, 'b>(rungs: &'a [Rung<'b>]) -> impl Iterator<Item = &'a Rung<'b>> {
    rungs.iter().filter(|rung| rung.name != TESTS)
}

pub(super) fn run(rungs: &[Rung<'_>], stages: &Stages) -> Vec<TargetCost> {
    checks(rungs).map(|rung| cost(rung, stages)).collect()
}

fn cost(rung: &Rung<'_>, stages: &Stages) -> TargetCost {
    TargetCost {
        kind: rung.name.to_owned(),
        target: rung.name.to_owned(),
        status: rung.status.to_owned(),
        span: stages.extent(rung.name),
        wall: rung.elapsed,
        cases: None,
        writes: rung.writes.clone(),
        cpu: Err("fastgate counts processor time for test targets only".into()),
        phases: Ok(Phases {
            test: Some(rung.elapsed),
            ..Phases::default()
        }),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        placement: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
    }
}
