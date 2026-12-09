//! Corroborating evidence only. The original worker failure stays authoritative.

use fastgate_diag::codes::queue::CAP_HIT_WITH_FAILURE;
#[cfg(target_os = "linux")]
use fastgate_diag::{Diagnostic, Location};
use serde_json::Value;

#[cfg(target_os = "linux")]
pub(crate) fn note(doc: &Value, exit: u8, cap: Option<u64>) -> Option<Diagnostic> {
    let cap = cap.filter(|_| exit == 1 && reports_enomem(doc))?;
    let cap = fastgate_base::format::bytes(cap);
    let job = doc["run_id"].as_str().unwrap_or("unknown");
    let leaf = leaf(doc);
    let subject = match leaf {
        Some((target, Some(part), _)) => format!("target `{target}` part `{part}` (job {job})"),
        Some((target, None, _)) => format!("target `{target}` (job {job})"),
        None => format!("job {job}"),
    };
    let mut warning = Diagnostic::warning(
        &CAP_HIT_WITH_FAILURE,
        format!(
            "{subject} reached its own {cap} memory cap and reported ENOMEM. The peak includes page cache. To check whether memory contributed, rerun with a larger grant using `fastgate queue exec --memory`"
        ),
    );
    if let Some((target, _, row)) = leaf
        && let Some(log) = row["log"].as_str().filter(|log| !log.is_empty())
    {
        warning = warning.at(Location::file(log).key(target_key(target)));
    }
    Some(warning)
}

#[cfg(target_os = "linux")]
/// A shared job with several targets or parts supplies job-wide evidence only.
fn leaf(doc: &Value) -> Option<(&str, Option<&str>, &Value)> {
    let [target] = doc["targets"].as_array()?.as_slice() else {
        return None;
    };
    let name = target["name"].as_str()?;
    match target["parts"].as_array().map(Vec::as_slice) {
        None | Some([]) => Some((name, None, target)),
        Some([part]) => Some((name, Some(part["name"].as_str()?), part)),
        _ => None,
    }
}

fn target_key(target: &str) -> String {
    format!("target.{target}")
}

pub(super) fn action_note<'a>(doc: &'a Value, target: &str, log: &str) -> Option<&'a str> {
    let key = target_key(target);
    rows(doc, "diagnostics").find(|row| {
        row["severity"] == "warning"
            && row["code"] == CAP_HIT_WITH_FAILURE.id
            && row["location"]["key"] == key
            && row["location"]["file"] == log
    })?["cause"]
        .as_str()
}

#[cfg(target_os = "linux")]
fn reports_enomem(doc: &Value) -> bool {
    let case = rows(doc, "failures").filter(|row| row["status"] == "failed");
    let diagnostic = rows(doc, "diagnostics").filter(|row| row["severity"] == "error");
    case.flat_map(|row| rows(row, "cause"))
        .chain(diagnostic.flat_map(|row| std::iter::once(&row["cause"]).chain(rows(row, "notes"))))
        .filter_map(Value::as_str)
        .any(allocation_failed)
}

#[cfg(target_os = "linux")]
pub(crate) fn allocation_failed(text: &str) -> bool {
    text.contains("(os error 12)")
        || text.contains("[Errno 12]")
        || text.contains("Cannot allocate memory")
        || text.contains("cannot allocate memory")
        || text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == "ENOMEM")
}

fn rows<'a>(doc: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    doc[key].as_array().into_iter().flatten()
}
