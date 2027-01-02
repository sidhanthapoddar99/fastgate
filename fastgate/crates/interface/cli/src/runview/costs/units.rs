//! The checks of a run's lint, types and checks: those of fastgate's own tools, and the commands
//! that the test runner ran.

use super::{kinds, targets, why_ran};
use fastgate_analytics::commands::UnitCost;
use serde_json::Value;
use std::time::Duration;

pub(super) fn all(doc: &Value) -> Vec<UnitCost> {
    let of = |kind: kinds::Kind<'_>| {
        let units = kind.targets().filter_map(|unit| cost(kind.name, unit));
        units.collect::<Vec<_>>()
    };
    kinds::beside(doc).flat_map(of).collect()
}

fn cost(step: &str, unit: &Value) -> Option<UnitCost> {
    let reused = targets::origin(unit).is_some();
    let ran = unit["wall_ms"].as_f64().filter(|ms| *ms > 0.0 && !reused);
    Some(UnitCost {
        step: step.to_owned(),
        unit: unit["name"].as_str()?.to_owned(),
        status: unit["status"].as_str()?.to_owned(),
        reused,
        time: ran.map(|ms| Duration::from_secs_f64(ms / 1000.0)),
        why_ran: ran.and_then(|_| why_ran::of(unit)),
    })
}
