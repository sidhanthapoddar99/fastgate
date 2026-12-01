//! Corroborating evidence only. The original worker failure stays authoritative.

use fast_gate_diag::{Diagnostic, codes::queue::CAP_HIT_WITH_FAILURE};
use serde_json::Value;

pub fn note(doc: &Value, exit: u8, cap: Option<u64>) -> Option<Diagnostic> {
    let cap = cap.filter(|_| exit == 1 && reports_enomem(doc))?;
    let cap = fast_gate_queue::bytes(cap);
    let job = doc["run_id"].as_str().unwrap_or("unknown");
    Some(Diagnostic::warning(
        &CAP_HIT_WITH_FAILURE,
        format!(
            "job {job} hit its own {cap} memory cap during the run. To check the cap, rerun with a larger grant using `fast-gate queue exec --memory`"
        ),
    ))
}

pub(super) fn action_note(doc: &Value) -> Option<&str> {
    rows(doc, "diagnostics")
        .find(|row| row["severity"] == "warning" && row["code"] == CAP_HIT_WITH_FAILURE.id)?
        ["cause"]
        .as_str()
}

fn reports_enomem(doc: &Value) -> bool {
    let case = rows(doc, "failures").filter(|row| row["status"] == "failed");
    let diagnostic = rows(doc, "diagnostics").filter(|row| row["severity"] == "error");
    case.flat_map(|row| rows(row, "cause"))
        .chain(diagnostic.flat_map(|row| std::iter::once(&row["cause"]).chain(rows(row, "notes"))))
        .filter_map(Value::as_str)
        .any(|text| {
            text.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == "ENOMEM")
        })
}

fn rows<'a>(doc: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    doc[key].as_array().into_iter().flatten()
}
