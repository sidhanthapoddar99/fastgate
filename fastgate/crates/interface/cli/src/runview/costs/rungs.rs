//! The steps of a gate beside its tests: lint, typecheck and check, each counted as one target. And
//! each thing that a run or such a step worked on, as its report lists it.

use super::targets::to_ram;
use super::{Stages, rows};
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
        cpu: Err("fastgate counts processor time for tests only".into()),
        phases: Ok(Phases {
            test: Some(rung.elapsed),
            ..Phases::default()
        }),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        // The commands that the test runner ran for it can have a folder in RAM, its checkers none.
        ram_bytes: rows(&rung.details["commands"], "targets").map(to_ram).sum(),
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
    }
}

/// The row of a report for a target, for a part of one, or for a unit of a gate's step.
#[derive(Clone, Copy)]
pub(crate) struct Listed<'a> {
    /// `test`, or the gate's step.
    pub kind: &'a str,
    pub target: &'a str,
    pub part: Option<&'a str>,
    pub row: &'a Value,
}

/// Those of the targets of one run's report. The parts of a target stand for it, without those that
/// a filter for one case left out.
pub(super) fn targets<'a>(kind: &'a str, doc: &'a Value) -> Vec<Listed<'a>> {
    let mut found = Vec::new();
    for whole in rows(doc, "targets") {
        let Some(target) = whole["name"].as_str() else {
            continue;
        };
        let listed = |part, row| Listed {
            kind,
            target,
            part,
            row,
        };
        let mut parts = rows(whole, "parts").peekable();
        if parts.peek().is_none() {
            found.push(listed(None, whole));
        }
        let parts = parts.filter(|row| row["status"] != "filtered");
        found.extend(parts.map(|row| listed(row["name"].as_str(), row)));
    }
    found
}

/// Those of the gate's other steps: its own checkers, and the commands that the test runner ran for
/// a step.
pub(super) fn units<'a>(rungs: &'a [Rung<'a>]) -> Vec<Listed<'a>> {
    let mut found = Vec::new();
    for step in checks(rungs) {
        let units = rows(step.details, "units").filter_map(|row| {
            Some(Listed {
                kind: step.name,
                target: row["name"].as_str()?,
                part: None,
                row,
            })
        });
        found.extend(units);
        found.extend(targets(step.name, &step.details["commands"]));
    }
    found
}
