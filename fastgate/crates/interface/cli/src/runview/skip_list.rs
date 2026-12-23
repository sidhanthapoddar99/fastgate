//! The cases that the project's skip list left out of a run, so a green run never reads as if they
//! had run.

use super::{rows, verdict::single_line};
use fastgate_run::session::TargetReport;
use fastgate_workspace::config::{Run, SkipEntry};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How many cases a plain-text view names. `--json` lists every one.
const MOST: usize = 5;

/// The target's `skip_list`, or `None` when the list left nothing out. A reused pass has no rows
/// to say it, and left out every case that the list names today, because its key holds them. In a
/// run that keeps to some cases it says those of them alone.
pub(super) fn document(target: &TargetReport, runs: &BTreeMap<String, Run>) -> Option<Value> {
    let mut skipped: Vec<SkipEntry> = target.skip_list.skipped.clone();
    for (leaf, _, pass) in target.reused_leaves(&[]) {
        let kept = |entry: &&SkipEntry| {
            let chosen = pass.chosen.as_ref();
            chosen.is_none_or(|chosen| chosen.left_out.contains(&entry.case))
        };
        let entries = runs.get(leaf).into_iter().flat_map(Run::left_out);
        let entries = entries.filter(kept).cloned();
        skipped.extend(entries.map(|mut entry| {
            if !target.parts.is_empty() {
                entry.case = format!("{leaf}::{}", entry.case);
            }
            entry
        }));
    }
    (!skipped.is_empty()).then(|| json!(skipped))
}

/// `skip list: py left out tests/a.py test_x until 2027-03-01: the sandbox is down`, for each case
/// of the document.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    let entries = rows(doc, "targets").flat_map(|target| {
        rows(target, "skip_list").map(|entry| line(target["name"].as_str(), entry))
    });
    let mut lines: Vec<String> = entries.collect();
    let more = lines.len().saturating_sub(MOST);
    lines.truncate(MOST);
    if more > 0 {
        lines.push(format!("skip list: {more} more case(s) left out"));
    }
    lines
}

fn line(target: Option<&str>, entry: &Value) -> String {
    let text = |key: &str| entry[key].as_str().unwrap_or_default();
    let owner = match text("owner") {
        "" => String::new(),
        owner => format!(" ({owner})"),
    };
    single_line(&format!(
        "skip list: {} left out `{}` until {}: {}{owner}",
        target.unwrap_or_default(),
        text("case"),
        text("until"),
        text("reason"),
    ))
}
