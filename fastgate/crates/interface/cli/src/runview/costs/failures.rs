//! Why a command failed, in the words of its report, which are already free of secrets.

use super::{Rung, rows, rungs};
use crate::runview::failures::Failure;
use fastgate_analytics::commands::{Cause, Failed};
use fastgate_analytics::outcome::{FAILED, NOT_RUN};
use serde::Deserialize;
use serde_json::Value;

/// Each failing case, then each target and step that failed without one, such as a build that did
/// not compile. A command that could not work at all gives one entry of its own.
pub(super) fn all(
    name: &str,
    doc: &Value,
    tests: &Value,
    rungs: &[Rung<'_>],
    exit: u8,
) -> Vec<Failed> {
    let mut out: Vec<Failed> = rows(tests, "failures").filter_map(case).collect();
    for target in rows(tests, "targets") {
        if let Some(name) = target["name"].as_str()
            && out.iter().all(|f| f.cause.target != name)
        {
            out.extend(of_target(name, target, tests));
        }
    }
    for rung in rungs::checks(rungs) {
        if matches!(rung.status, FAILED | NOT_RUN) {
            out.extend(
                finding(rung)
                    .or_else(|| errors(rung.details).find_map(|e| said(rung.name, rung.status, e)))
                    .or_else(|| silent(rung.name, rung.status)),
            );
        }
    }
    if out.is_empty() && !matches!(exit, 0 | 130) {
        let status = if exit == 1 { FAILED } else { NOT_RUN };
        let mut errors = errors(doc).chain(errors(tests));
        out.extend(errors.find_map(|error| said(name, status, error)));
    }
    out
}

/// One case that failed, as the report lists it.
fn case(failure: &Value) -> Option<Failed> {
    let f = Failure::deserialize(failure).ok()?;
    let status = serde_json::to_value(f.status).ok()?;
    let why = serde_json::to_value(f.why).ok()?;
    Some(Failed {
        cause: Cause {
            target: f.target,
            location: f.location,
            lines: f.cause,
        },
        case_id: f.case,
        status: status.as_str()?.to_owned(),
        why: why.as_str().map(str::to_owned),
        same_cause: u32::try_from(f.same_cause_count).unwrap_or(u32::MAX),
        same_cases: f.same_cause,
        rerun: Some(f.rerun),
        log: Some(f.log).filter(|log| !log.is_empty()),
    })
}

/// The first finding of a step's first failing unit.
fn finding(rung: &Rung<'_>) -> Option<Failed> {
    let unit = rows(rung.details, "units").find(|unit| unit["status"] == FAILED)?;
    let finding = rows(unit, "findings").next()?;
    let message = finding["message"].as_str()?;
    let line = match finding["rule"].as_str() {
        Some(rule) => format!("{message} ({rule})"),
        None => message.to_owned(),
    };
    Some(failed(rung.name, rung.status, place(finding), vec![line]))
}

/// Why one target failed, in its own words only. Another target's error says nothing about this one,
/// and a target that another one stopped, or that never started, has no fault of its own: its row
/// carries the state it was left in.
fn of_target(name: &str, target: &Value, report: &Value) -> Option<Failed> {
    const NO_FAULT: [&str; 5] = [
        "not_started",
        "expired_before_exec",
        "fail_fast_before_exec",
        "fail_fast_after_exec",
        "stopped",
    ];
    let status = target["status"].as_str()?;
    let left = target["state"].as_str();
    if !matches!(status, FAILED | NOT_RUN) || left.is_some_and(|left| NO_FAULT.contains(&left)) {
        return None;
    }
    let quoted = format!("`{name}`");
    let alone = rows(report, "targets").count() == 1;
    let own = |error: &&Value| match error["target"].as_str() {
        Some(owner) => owner == name,
        // Only a run of several targets names them, and nothing but its target fails a run of one.
        None => {
            let cause = error["cause"].as_str();
            alone || cause.is_some_and(|cause| cause.contains(&quoted))
        }
    };
    let log = target["log"].as_str().filter(|log| !log.is_empty());
    errors(report)
        .filter(own)
        .find_map(|error| said(name, status, error))
        .or_else(|| silent(name, status))
        .map(|f| Failed {
            log: log.map(str::to_owned),
            ..f
        })
}

fn errors(report: &Value) -> impl Iterator<Item = &Value> {
    rows(report, "diagnostics").filter(|d| d["severity"] == "error")
}

/// A failure in the words of `error`: those of the tool that failed, which are the same however
/// the target was built, else fastgate's own.
fn said(target: &str, status: &str, error: &Value) -> Option<Failed> {
    let words = error["tool_error"]
        .as_str()
        .or_else(|| error["cause"].as_str())?;
    let lines = words.lines().take(6).map(str::to_owned).collect();
    Some(failed(target, status, place(&error["location"]), lines))
}

/// A failure that came with no words: its status is all that is known.
fn silent(target: &str, status: &str) -> Option<Failed> {
    (status == FAILED).then(|| failed(target, status, None, vec![status.to_owned()]))
}

fn failed(target: &str, status: &str, location: Option<String>, lines: Vec<String>) -> Failed {
    Failed {
        cause: Cause {
            target: target.to_owned(),
            location,
            lines,
        },
        case_id: String::new(),
        status: status.to_owned(),
        why: None,
        same_cause: 0,
        same_cases: Vec::new(),
        rerun: None,
        log: None,
    }
}

/// `file:line:column`, with each part present only when known.
fn place(at: &Value) -> Option<String> {
    let mut place = at["file"].as_str()?.to_owned();
    for key in ["line", "column"] {
        match at[key].as_u64() {
            Some(n) => place.push_str(&format!(":{n}")),
            None => break,
        }
    }
    Some(place)
}

impl super::Costs {
    /// Mention one earlier pass only when both executions have evidence for the same
    /// work and the history says that this particular case ran and passed on its first try.
    pub(super) fn previously_passed(&self) -> Option<String> {
        use fastgate_analytics::commands::{Proof, case_mark, passed_before};

        let command = &self.command;
        if command.exit != 1 || command.edited.is_some() || command.failures.is_empty() {
            return None;
        }
        let failed = command.failures.iter().filter(|f| !f.case_id.is_empty());
        let reader = fastgate_analytics::timings::open_reader(&self.origin.home).ok()??;
        for proof in &self.records.proofs {
            if proof.kind != Proof::TEST || proof.checked.as_deref() != Some(Proof::RED) {
                continue;
            }
            let earlier =
                passed_before(&reader, &command.project, command.started_ms, proof).ok()?;
            for case in failed.clone().filter(|f| f.cause.target == proof.target) {
                let name = case.case_id.as_str();
                let own = match &proof.part {
                    None => Some(name),
                    Some(part) => name
                        .strip_prefix(part)
                        .and_then(|rest| rest.strip_prefix("::")),
                };
                if own.is_some_and(|id| earlier.contains(&case_mark(id))) {
                    let name = crate::runview::verdict::single_line(name);
                    return Some(format!(
                        "{}: {name} passed before on the same recorded inputs",
                        proof.target
                    ));
                }
            }
        }
        None
    }
}
