//! Add the project's advisory snapshot to fresh, settled run output.

use super::Mode;
use crate::commands::insights;
use crate::runview::record::History;
use fastgate_status::insights::{CurrentRun, Observation, refresh};
use serde_json::{Value, json};

pub(super) fn after_work(
    history: Option<&History>,
    mode: Mode,
    show: bool,
    exit: u8,
    doc: &mut Value,
) -> String {
    if exit > 1 || doc["command"] != "run" {
        return String::new();
    }
    let Some(history) = history.filter(|history| has_measurements(history)) else {
        return String::new();
    };
    let observation = Observation {
        current: history
            .rows
            .iter()
            .map(|row| CurrentRun {
                id: &row.id,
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
        ..Observation::default()
    };
    let Some(snapshot) = refresh(&history.home, &history.project, observation) else {
        return String::new();
    };
    if mode.json()
        && let Some(suggestions) = insights::suggestions(&snapshot)
    {
        doc["insights"] = json!(suggestions);
    }
    if show && matches!(mode, Mode::Live | Mode::Text) {
        return insights::text(&snapshot);
    }
    String::new()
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
