//! The public verdict comes from the settled report, after queue and runner reconciliation.

use super::{failures::Failure, rows};
use crate::frame::render;
use crate::frame::{emit::Printed, events::Mode};
use counts::Counts;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_run::{CaseStatus, TargetStatus};
use serde::Serialize;
use serde_json::{Value, json};
use std::borrow::Cow;

mod counts;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Action<'a> {
    Fix { location: Cow<'a, str> },
    Rerun { command: &'a str },
    Wait { reason: &'a str },
    Setup { reason: &'a str, command: String },
}

impl<'a> Action<'a> {
    pub(crate) fn failure(failure: &'a Failure) -> Self {
        match &failure.location {
            Some(location) => Self::Fix {
                location: location.into(),
            },
            None => Self::Rerun {
                command: &failure.rerun,
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Green,
    Red,
    CouldNotRun,
    NoWork,
}

pub(crate) fn add(
    printed: &mut Printed,
    doc: &mut Value,
    elapsed_ms: u64,
    observed: Option<&Failure>,
    mode: Mode,
) {
    let counts = Counts::of(doc);
    let state = classify(printed, doc, &counts);
    let first_failure = first_failure(doc, observed);
    let diagnostic = diagnostic(doc);
    let reason = reason(&state, doc, first_failure.as_ref(), diagnostic);
    let (action, cap_note) = action(&state, first_failure.as_ref(), doc, diagnostic, &reason);
    let next_action = action.as_ref().map(|action| action_doc(action, cap_note));
    doc["verdict"] = json!({
        "state": state,
        "reason": reason,
        "targets": counts,
        "elapsed_ms": elapsed_ms,
        "first_failure": first_failure,
    });
    if let Some(action) = next_action {
        doc["next_action"] = action;
    }
    if mode == Mode::Usage {
        printed.stdout = refused_line(doc);
    }
}

fn action_doc(action: &Action<'_>, note: Option<&str>) -> Value {
    let mut doc = json!(action);
    if let Some(note) = note {
        doc["note"] = json!(note);
    }
    doc
}

/// What a refused command line prints on stdout: it ran no target, so every count is 0.
fn refused_line(doc: &Value) -> String {
    let next = doc["next_action"]["command"]
        .as_str()
        .map(|command| single_line(&format!("setup: {command}")))
        .map(|next| format!("next: {next}\n"));
    format!(
        "COULD NOT RUN {} · 0 passed · 0 failed · 0 not run · 0 no tests · {:.2} s\n{}",
        single_line(doc["verdict"]["reason"].as_str().unwrap_or_default()),
        doc["verdict"]["elapsed_ms"].as_f64().unwrap_or_default() / 1000.0,
        next.unwrap_or_default(),
    )
}

fn classify(printed: &mut Printed, doc: &mut Value, counts: &Counts) -> State {
    match printed.exit {
        0 if counts.selected == 0 && doc["no_work"].is_string() => State::NoWork,
        0 if counts.proved(doc) => State::Green,
        0 => {
            let d = Diagnostic::error(&code::INTERNAL, "the run has no complete pass evidence");
            doc["diagnostics"] = json!([render::json(&d)]);
            doc["ok"] = json!(false);
            doc["exit_code"] = json!(3);
            printed.stderr.push_str(&render::text(&d));
            printed.exit = 3;
            State::CouldNotRun
        }
        1 => State::Red,
        _ => State::CouldNotRun,
    }
}

fn first_failure(doc: &Value, observed: Option<&Failure>) -> Option<Failure> {
    let failed = rows(doc, "failures").filter(|row| row["status"] == CaseStatus::Failed.name());
    if let Some(observed) = observed
        && let Some(row) = failed.clone().find(|row| includes(row, observed))
    {
        let mut settled: Failure = serde_json::from_value(row.clone()).ok()?;
        if settled.case != observed.case {
            let original = std::mem::replace(&mut settled.case, observed.case.clone());
            settled.same_cause.retain(|case| *case != settled.case);
            settled.same_cause.push(original);
            settled.rerun.clone_from(&observed.rerun);
            settled.duration_ms = None;
        }
        return Some(settled);
    }
    serde_json::from_value(failed.clone().next()?.clone()).ok()
}

fn includes(row: &Value, failure: &Failure) -> bool {
    row["target"] == failure.target
        && (row["case"] == failure.case
            || row["same_cause"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| *id == failure.case)))
}

fn diagnostic(doc: &Value) -> &Value {
    let mut errors = rows(doc, "diagnostics").filter(|d| d["severity"] == "error");
    errors
        .clone()
        .find(|d| d["exit_class"] == "could-not-run")
        .or_else(|| errors.next())
        .unwrap_or(&Value::Null)
}

fn reason(state: &State, doc: &Value, failure: Option<&Failure>, diagnostic: &Value) -> String {
    match state {
        State::Green => String::new(),
        State::NoWork => match doc["no_work"].as_str() {
            Some("no_tests") => super::untested::NONE.into(),
            Some("nothing_changed") => "nothing changed".into(),
            Some("nothing_reached") => "no change reaches a check".into(),
            _ => "every changed path was ignored".into(),
        },
        State::Red if failure.is_some() => failure_reason(failure.expect("confirmed failure")),
        _ => diagnostic["cause"]
            .as_str()
            .filter(|cause| !cause.is_empty())
            .map(|cause| super::faults::Causes::of(doc).say(cause))
            .or_else(|| diagnostic["title"].as_str().map(Cow::from))
            .unwrap_or_else(|| {
                if doc["exit_code"] == 130 {
                    "the run was interrupted"
                } else {
                    "the run did not prove a pass"
                }
                .into()
            })
            .into(),
    }
}

fn action<'a>(
    state: &State,
    failure: Option<&'a Failure>,
    doc: &'a Value,
    diagnostic: &Value,
    reason: &'a str,
) -> (Option<Action<'a>>, Option<&'a str>) {
    if matches!(state, State::Green | State::NoWork) {
        return (None, None);
    }
    if matches!(state, State::Red) {
        if let Some(failure) = failure {
            let note = super::cap::action_note(doc, &failure.target, &failure.log);
            return (Some(Action::failure(failure)), note);
        }
        if diagnostic["code"] != fastgate_diag::codes::run::NO_TESTS.id
            && let Some((target, log)) = first_failed_build(doc)
        {
            let note = target.and_then(|target| super::cap::action_note(doc, target, log));
            let place = failed_build_place(doc).unwrap_or_else(|| log.into());
            return (Some(Action::Fix { location: place }), note);
        }
    }
    (diagnostic_action(diagnostic, reason), None)
}

fn diagnostic_action<'a>(diagnostic: &Value, reason: &'a str) -> Option<Action<'a>> {
    diagnostic["next"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            diagnostic["code"]
                .as_str()
                .map(|code| format!("fastgate explain {code}"))
        })
        .map(|command| Action::Setup { reason, command })
}

pub(crate) fn first_failed_build(doc: &Value) -> Option<(Option<&str>, &str)> {
    doc["targets"]
        .as_array()?
        .iter()
        .filter(|target| target["status"] == TargetStatus::Failed.name())
        .find_map(|target| Some((target["name"].as_str(), failed_build_log(target)?)))
}

/// Where the tool that failed the build put its first error.
fn failed_build_place(doc: &Value) -> Option<Cow<'_, str>> {
    rows(doc, "diagnostics")
        .filter(|said| said["severity"] == "error" && said["tool_error"].is_string())
        .find_map(|said| super::faults::place(&said["location"]))
        .map(Cow::Owned)
}

fn failed_build_log(target: &Value) -> Option<&str> {
    let failed = match target["parts"].as_array() {
        Some(parts) => parts
            .iter()
            .find(|part| part["status"] == TargetStatus::Failed.name())?,
        None => target,
    };
    failed["log"].as_str().filter(|log| !log.is_empty())
}

fn failure_reason(failure: &Failure) -> String {
    let cause = failure.cause.first().map_or("check failed", String::as_str);
    format!("{} / {} — {cause}", failure.target, failure.case)
}

pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .take(480)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
