//! The stop record of a run that ended early, with the command for its remaining work.

use super::output::Shown;
use crate::frame::usage_error::quote;
use fastgate_run::{CaseStatus, session::Stopped};
use serde_json::{Value, json};
use std::fmt::Write;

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
