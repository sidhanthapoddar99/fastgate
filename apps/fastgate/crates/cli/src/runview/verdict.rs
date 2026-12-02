//! The public verdict comes from the settled report, after queue and runner reconciliation.

use super::failures::Failure;
use crate::frame::{
    emit::{self, Printed},
    events::Mode,
};
use counts::Counts;
use fastgate_diag::{Diagnostic, codes::cli as code, render};
use serde::Serialize;
use serde_json::{Value, json};

mod counts;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action<'a> {
    Fix { location: &'a str },
    Rerun { command: &'a str },
    Wait { reason: &'a str },
    Setup { reason: &'a str, command: String },
}

impl<'a> Action<'a> {
    pub fn failure(failure: &'a Failure) -> Self {
        match &failure.location {
            Some(location) => Self::Fix { location },
            None => Self::Rerun {
                command: &failure.rerun,
            },
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Fix { location } => format!("fix {location}"),
            Self::Rerun { command } => format!("rerun {command}"),
            Self::Wait { reason } => format!("wait for {reason}"),
            Self::Setup { command, .. } => format!("setup: {command}"),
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

impl State {
    fn text(&self) -> &str {
        match self {
            Self::Green => "GREEN",
            Self::Red => "RED",
            Self::CouldNotRun => "COULD NOT RUN",
            Self::NoWork => "NO WORK",
        }
    }
}

pub fn add(
    printed: &mut Printed,
    doc: &mut Value,
    elapsed_ms: u64,
    observed: Option<&Failure>,
    max_output: usize,
    mode: Mode,
) {
    let counts = Counts::of(doc);
    let state = classify(printed, doc, &counts);
    let first_failure = first_failure(doc, observed);
    let diagnostic = diagnostic(doc);
    let reason = reason(&state, doc, first_failure.as_ref(), diagnostic);
    let (action, cap_note) = action(&state, first_failure.as_ref(), doc, diagnostic, &reason);
    let next_line = action
        .as_ref()
        .filter(|_| !mode.json())
        .map(|action| next_line(action, cap_note));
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
    if !mode.json() {
        let mut summary = headline(&state, &reason, &counts, elapsed_ms);
        if let Some(next_line) = next_line {
            summary.push_str(&format!("next: {}\n", single_line(&next_line)));
        }
        printed.stdout.insert_str(0, &summary);
        if mode == Mode::Text {
            let failures = super::failures::from_document(doc);
            printed
                .stdout
                .push_str(&super::failures::text(&failures, max_output).0);
        }
    }
}

fn action_doc(action: &Action<'_>, note: Option<&str>) -> Value {
    let mut doc = json!(action);
    if let Some(note) = note {
        doc["note"] = json!(note);
    }
    doc
}

fn next_line(action: &Action<'_>, note: Option<&str>) -> String {
    let text = action.text();
    match note {
        Some(note) => format!("{note}. Then {text}"),
        None => text,
    }
}

fn classify(printed: &mut Printed, doc: &mut Value, counts: &Counts) -> State {
    match printed.exit {
        0 if doc["no_work"] == "every_change_ignored" && counts.selected == 0 => State::NoWork,
        0 if counts.proved(doc) => State::Green,
        0 => {
            let d = Diagnostic::error(&code::INTERNAL, "the run has no complete pass evidence");
            let failed = emit::failed(true, "run", std::slice::from_ref(&d), 3);
            doc["diagnostics"] = serde_json::from_str::<Value>(&failed.stdout)
                .expect("a diagnostic envelope")["diagnostics"]
                .clone();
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
    let failures = doc["failures"].as_array()?;
    let failed = failures.iter().filter(|row| row["status"] == "failed");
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
    doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["severity"] == "error" && d["exit_class"] == "could-not-run")
        .or_else(|| {
            doc["diagnostics"]
                .as_array()?
                .iter()
                .find(|d| d["severity"] == "error")
        })
        .unwrap_or(&Value::Null)
}

fn reason(state: &State, doc: &Value, failure: Option<&Failure>, diagnostic: &Value) -> String {
    match state {
        State::Green => String::new(),
        State::NoWork => "every changed path was ignored".into(),
        State::Red if failure.is_some() => failure_reason(failure.expect("confirmed failure")),
        _ => diagnostic["cause"]
            .as_str()
            .filter(|cause| !cause.is_empty())
            .or_else(|| diagnostic["title"].as_str())
            .unwrap_or_else(|| {
                if doc["exit_code"] == 130 {
                    "the run was interrupted"
                } else {
                    "the run did not prove a pass"
                }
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
            return (Some(Action::Fix { location: log }), note);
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
        .filter(|target| target["status"] == "failed")
        .find_map(|target| Some((target["name"].as_str(), failed_build_log(target)?)))
}

fn failed_build_log(target: &Value) -> Option<&str> {
    let failed = match target["parts"].as_array() {
        Some(parts) => parts.iter().find(|part| part["status"] == "failed")?,
        None => target,
    };
    failed["log"].as_str().filter(|log| !log.is_empty())
}

fn headline(state: &State, reason: &str, c: &Counts, elapsed_ms: u64) -> String {
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!(" {}", single_line(reason))
    };
    format!(
        "{}{reason} · {} passed · {} failed · {} cached · {} not run · {} no tests · {:.2} s\n",
        state.text(),
        c.passed,
        c.failed,
        c.cached,
        c.not_run,
        c.no_tests,
        elapsed_ms as f64 / 1000.0,
    )
}

pub fn reported_line(failure: &Failure) -> String {
    let reason = failure_reason(failure);
    format!(
        "REPORTED FAILURE {} · {}\n",
        single_line(&reason),
        single_line(&Action::failure(failure).text()),
    )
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
