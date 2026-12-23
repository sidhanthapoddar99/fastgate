//! The units of a gate's lint, typecheck and check steps: its own checkers, and the commands that
//! the test runner ran for a step.

use super::{Rung, rows, rungs, targets, why_ran};
use fastgate_analytics::commands::UnitCost;
use fastgate_analytics::outcome;
use serde_json::Value;
use std::time::Duration;

pub(super) fn all(steps: &[Rung<'_>]) -> Vec<UnitCost> {
    rungs::checks(steps).flat_map(of).collect()
}

fn of<'a>(step: &'a Rung<'_>) -> impl Iterator<Item = UnitCost> + 'a {
    let checkers = rows(step.details, "units").map(|unit| (unit, unit["millis"].as_f64()));
    let commands = rows(&step.details["commands"], "targets");
    let commands = commands.map(|target| (target, target["wall_ms"].as_f64()));
    let units = checkers.chain(commands);
    units.filter_map(|(unit, ms)| cost(step.name, unit, ms))
}

fn cost(step: &str, unit: &Value, ms: Option<f64>) -> Option<UnitCost> {
    let reused = targets::origin(unit).is_some();
    let ran = ms.filter(|ms| *ms > 0.0 && !reused);
    Some(UnitCost {
        step: step.to_owned(),
        unit: unit["name"].as_str()?.to_owned(),
        status: match unit["status"].as_str()? {
            // The word of a checker's report.
            "not-run" => outcome::NOT_RUN.to_owned(),
            status => status.to_owned(),
        },
        reused,
        time: ran.map(|ms| Duration::from_secs_f64(ms / 1000.0)),
        why_ran: ran.and_then(|_| why_ran::of(unit)),
    })
}
