//! What the report of a run says of one kind of check.

use serde_json::Value;

/// The kinds of check, in the order in which a run takes them.
pub(crate) const KINDS: [&str; 4] = ["lint", "types", "tests", "checks"];

/// The report with what it says of the kind `name` alone: its entry in `kinds`, and the targets,
/// steps and diagnostics that name it.
#[track_caller]
pub(crate) fn kind(report: &Value, name: &str) -> Value {
    let entry = report["kinds"].as_array().into_iter().flatten();
    let entry = entry
        .filter_map(Value::as_object)
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("the run took no {name}: {report:#}"));
    let mut own = report.clone();
    own["left_out"].take();
    for rows in ["targets", "steps", "diagnostics"] {
        if let Some(rows) = own[rows].as_array_mut() {
            rows.retain(|row| row["kind"] == name);
        }
    }
    for (key, said) in entry {
        own[key] = said.clone();
    }
    own
}

/// [`kind`] of each kind that the run took.
pub(crate) fn kinds(report: &Value) -> Vec<Value> {
    let entries = report["kinds"].as_array().into_iter().flatten();
    let names = entries.filter_map(|entry| entry["name"].as_str());
    names.map(|name| kind(report, name)).collect()
}

/// The row of the check `name` in `targets`.
#[track_caller]
pub(crate) fn row<'r>(report: &'r Value, name: &str) -> &'r Value {
    let mut rows = report["targets"].as_array().into_iter().flatten();
    rows.find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no row of {name}: {report:#}"))
}

/// The first error of the report. A warning about the config may stand before it.
#[track_caller]
pub(crate) fn error(report: &Value) -> &Value {
    let mut said = report["diagnostics"].as_array().into_iter().flatten();
    said.find(|said| said["severity"] == "error")
        .unwrap_or_else(|| panic!("the run gives no error: {report:#}"))
}

/// Whether the report says that the changes since `reference` narrowed the run.
pub(crate) fn since(report: &Value, reference: &str) -> bool {
    let line = report["narrowed"]["line"].as_str().unwrap_or_default();
    line.contains(&format!("the changes since {reference} do not reach"))
}
