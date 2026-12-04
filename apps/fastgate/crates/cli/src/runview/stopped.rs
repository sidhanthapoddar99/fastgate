//! The first failure, its neighbourhood and the remaining work of a stopped run.

use super::output::Shown;
use crate::frame::usage_error::quote;
use fastgate_run::{CaseStatus, session::Stopped};
use serde_json::{Value, json};
use std::fmt::Write;

pub(super) fn first(stop: &Stopped) -> String {
    let case = stop
        .first_case
        .as_ref()
        .map_or("unknown", |id| id.0.as_str());
    format!(
        "stopped after the first failure in {}: {case:?}\n",
        stop.target
    )
}

pub(super) fn remainder(s: &Shown<'_>, stop: &Stopped) -> String {
    let mut out = String::new();
    if !stop.neighbourhood.is_empty() {
        out.push_str("neighbourhood\n");
        for case in &stop.neighbourhood {
            let status = match case.status {
                CaseStatus::Passed => "passed",
                CaseStatus::Failed => "failed",
                CaseStatus::NotRun => "not run",
                CaseStatus::Unjudged => "unjudged",
            };
            let _ = writeln!(out, "  {status} {:?}", case.case.0);
        }
    }
    if let Some(cases) = &stop.not_run {
        let _ = writeln!(
            out,
            "not run in {}: {} selected case(s)",
            stop.target,
            cases.len()
        );
        for id in cases {
            let _ = writeln!(out, "  {:?}", id.0);
        }
    } else {
        let _ = writeln!(
            out,
            "not run in {}: selected case count unknown",
            stop.target
        );
    }
    if !stop.untouched_targets.is_empty() {
        let _ = writeln!(
            out,
            "targets not run, case counts unknown: {}",
            stop.untouched_targets.join(", ")
        );
    }
    if !stop.untouched_parts.is_empty() {
        let _ = writeln!(
            out,
            "parts not run in {}, case counts unknown: {}",
            stop.target,
            stop.untouched_parts.join(", ")
        );
    }
    if let Some(cmd) = rerun(s, stop) {
        let _ = writeln!(out, "run the remaining selection with {cmd}");
    }
    out
}

pub(super) fn document(s: &Shown<'_>) -> Value {
    let Some(stop) = &s.report.stopped else {
        return Value::Null;
    };
    let mut value = json!(stop);
    value["rerun"] = json!(rerun(s, stop));
    value
}

fn rerun(s: &Shown<'_>, stop: &Stopped) -> Option<String> {
    let missed_neighbour = stop
        .neighbourhood
        .iter()
        .any(|case| case.status == CaseStatus::NotRun);
    let repeat_target = missed_neighbour
        || !stop.untouched_parts.is_empty()
        || stop.not_run.as_ref().is_none_or(|ids| !ids.is_empty());
    let targets = repeat_target
        .then_some(&stop.target)
        .into_iter()
        .chain(&stop.untouched_targets);
    let mut cmd = format!("{} --no-fail-fast", s.rerun);
    if let Some((flag, text)) = s.report.filter.as_deref().and_then(|f| f.split_once(' '))
        && !missed_neighbour
        && !text.contains(fastgate_workspace::config::secret::MASK)
    {
        let _ = write!(cmd, " {flag} {}", quote(text));
    }
    let mut targets = targets.peekable();
    targets.peek()?;
    for target in targets {
        let _ = write!(cmd, " {}", quote(target));
    }
    Some(cmd)
}
