//! Why a command failed, in the words of its report, which are already free of secrets.

use super::{Rung, array, rungs};
use crate::runview::failures::Failure;
use fastgate_analytics::commands::{Cause, Failed};
use serde::Deserialize;
use serde_json::Value;

const NOT_RUN: &str = "not_run";
const FAILED: &str = "failed";

/// Each failing case, then each target and step that failed without one, such as a build that did
/// not compile. A command that could not work at all gives one entry of its own.
pub(super) fn all(
    name: &str,
    doc: &Value,
    tests: &Value,
    rungs: &[Rung<'_>],
    exit: u8,
) -> Vec<Failed> {
    let mut out: Vec<Failed> = array(&tests["failures"]).filter_map(case).collect();
    for target in array(&tests["targets"]) {
        let (Some(name), Some(status)) = (target["name"].as_str(), target["status"].as_str())
        else {
            continue;
        };
        if matches!(status, FAILED | NOT_RUN) && out.iter().all(|f| f.cause.target != name) {
            let log = target["log"].as_str().filter(|log| !log.is_empty());
            out.extend(said(name, status, tests).map(|f| Failed {
                log: log.map(str::to_owned),
                ..f
            }));
        }
    }
    for rung in rungs::checks(rungs) {
        if matches!(rung.status, FAILED | NOT_RUN) {
            out.extend(finding(rung).or_else(|| said(rung.name, rung.status, rung.details)));
        }
    }
    if out.is_empty() && !matches!(exit, 0 | 130) {
        let status = if exit == 1 { FAILED } else { NOT_RUN };
        out.extend(said(name, status, doc).or_else(|| said(name, status, tests)));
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
    let unit = array(&rung.details["units"]).find(|unit| unit["status"] == FAILED)?;
    let finding = array(&unit["findings"]).next()?;
    let message = finding["message"].as_str()?;
    let line = match finding["rule"].as_str() {
        Some(rule) => format!("{message} ({rule})"),
        None => message.to_owned(),
    };
    Some(failed(rung.name, rung.status, place(finding), vec![line]))
}

/// The error in `report` that names `target`, else its first error.
fn said(target: &str, status: &str, report: &Value) -> Option<Failed> {
    let errors = || array(&report["diagnostics"]).filter(|d| d["severity"] == "error");
    let quoted = format!("`{target}`");
    let error = errors()
        .find(|d| {
            d["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains(&quoted))
        })
        .or_else(|| errors().next())?;
    let lines = error["cause"].as_str()?.lines().take(6).map(str::to_owned);
    Some(failed(
        target,
        status,
        place(&error["location"]),
        lines.collect(),
    ))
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
