//! Add the project's advisory snapshot to fresh, settled run output.

use super::Mode;
use crate::commands::insights;
use crate::runview::record::{History, epoch_ms};
use fastgate_analytics::insights::{CurrentRun, Observation, Snapshot, refresh};
use serde_json::{Value, json};

/// The suggestions the run holds now, and what the live view says of them.
pub(super) fn after_work(
    history: Option<&History>,
    mode: Mode,
    show: bool,
    exit: u8,
    doc: &mut Value,
) -> (Option<Snapshot>, String) {
    if exit > 1 || doc["command"] != "run" {
        return (None, String::new());
    }
    let Some(history) = history.filter(|history| has_measurements(history)) else {
        return (None, String::new());
    };
    let observation = Observation {
        current: history
            .rows
            .iter()
            .map(|row| CurrentRun {
                id: &row.id,
                started_ms: epoch_ms(row.timing.started).unwrap_or_default(),
                width: row.timing.width,
                filtered: row.timing.filter.is_some(),
                over_full: row.timing.over_full,
                targets: &row.targets,
                cases: &row.cases,
            })
            .collect(),
        memory: history
            .rows
            .iter()
            .filter_map(|row| row.memory.clone())
            .collect(),
        configured: history.configured.clone(),
        ..Observation::default()
    };
    let Some(snapshot) = refresh(&history.home, &history.project, observation) else {
        return (None, String::new());
    };
    if mode.json()
        && let Some(suggestions) = insights::suggestions(&snapshot)
    {
        doc["insights"] = json!(suggestions);
    }
    let said = match show && mode == Mode::Live {
        true => insights::text(&snapshot),
        false => String::new(),
    };
    (Some(snapshot), said)
}

fn has_measurements(history: &History) -> bool {
    history
        .rows
        .iter()
        .flat_map(|row| &row.targets)
        .any(|target| {
            matches!(target.status.as_str(), "passed" | "failed") && !target.wall.is_zero()
        })
}
