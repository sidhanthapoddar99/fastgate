//! What one kind of checks came to.

use crate::commands::ladder::supervisor::fault;
use crate::frame::{
    emit,
    spec::{Failure, Outcome},
};
use crate::runview::{rows, verdict};
use crate::selection::step::Step;
use fastgate_diag::findings::report::{from_cache, unknown_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::commands::ladder) enum Status {
    Passed,
    Failed,
    CouldNotRun,
    Interrupted,
    NoWork,
    NotRun,
}

impl Status {
    pub(super) fn exit(self) -> Option<u8> {
        match self {
            Self::Passed | Self::NoWork => Some(0),
            Self::Failed => Some(1),
            Self::CouldNotRun => Some(3),
            Self::Interrupted => Some(130),
            Self::NotRun => None,
        }
    }

    /// Whether it lets the gate pass: a rung that passed, or one that had nothing to check.
    pub(in crate::commands::ladder) fn passes(self) -> bool {
        self.exit() == Some(0)
    }

    /// Whether the gate ends with this rung. One that goes on after a failure ends only when it is
    /// interrupted.
    pub(in crate::commands::ladder) fn stops(self, goes_on: bool) -> bool {
        self == Self::Interrupted || (self == Self::Failed && !goes_on)
    }

    /// Whether the rung ended, and with nothing that stops the gate.
    pub(super) fn lets_the_next_run(self, goes_on: bool) -> bool {
        self != Self::NotRun && !self.stops(goes_on)
    }

    /// Why a check of this rung has no result although the run takes it. `None` when every check that
    /// has none was not selected.
    pub(super) fn left_checks(self) -> Option<&'static str> {
        match self {
            Self::NotRun => Some("an earlier kind of check stopped the run first"),
            Self::CouldNotRun => Some("the run could not get to it"),
            Self::Interrupted => Some("the run was stopped first"),
            Self::Passed | Self::Failed | Self::NoWork => None,
        }
    }

    /// Of two parts of one rung, the status the rung takes: one that stopped wins over one that
    /// failed, which wins over one that could not run, and any of them over a pass.
    fn worse(self, other: Self) -> Self {
        let rank = |status: Self| match status {
            Self::NotRun | Self::NoWork => 0,
            Self::Passed => 1,
            Self::CouldNotRun => 2,
            Self::Failed => 3,
            Self::Interrupted => 4,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::commands::ladder) struct Row {
    pub(in crate::commands::ladder) step: Step,
    pub(in crate::commands::ladder) status: Status,
    pub(super) elapsed_ms: Option<u64>,
    pub(super) details: Option<Value>,
    /// What a reader is told under the line of the step.
    pub(super) lines: Vec<String>,
    /// What the step's processes wrote, where the system counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::commands::ladder) write_bytes: Option<u64>,
    /// CPU time of the step's tools together. Tests report theirs by target instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::commands::ladder) cpu_ms: Option<u64>,
}

impl Row {
    pub(in crate::commands::ladder) fn new(
        step: Step,
        status: Status,
        elapsed: Duration,
        details: Option<Value>,
    ) -> Self {
        Self {
            step,
            status,
            elapsed_ms: Some(fastgate_base::time::millis(elapsed)),
            details,
            lines: Vec::new(),
            write_bytes: None,
            cpu_ms: None,
        }
    }

    /// Makes the rung a failed one for the targets in `failed`. How long it took, and how the rest
    /// of it ended, is known only when it had told so.
    pub(super) fn failed_before_stop(&mut self, failed: Value) {
        self.status = Status::Failed;
        let told = self.details.take().and_then(|told| match told {
            Value::Object(told) => Some(told),
            _ => None,
        });
        let mut details = told.unwrap_or_default();
        details.insert("failed_before_stop".into(), failed);
        self.details = Some(Value::Object(details));
    }

    /// The row of `step`, whose own checks ended with `result`.
    pub(in crate::commands::ladder) fn outcome(
        step: Step,
        result: Result<Outcome, Failure>,
        elapsed: Duration,
    ) -> Self {
        let command = if step == Step::Test {
            "run"
        } else {
            step.name()
        };
        Self::judged((step, command), result, elapsed)
    }

    /// The row of the command units of `step`, which the test runner ran.
    pub(in crate::commands::ladder) fn commands(
        step: Step,
        result: Result<Outcome, Failure>,
        elapsed: Duration,
    ) -> Self {
        Self::judged((step, "run"), result, elapsed)
    }

    /// `name` is the command whose report `result` is.
    fn judged(
        (step, name): (Step, &str),
        result: Result<Outcome, Failure>,
        elapsed: Duration,
    ) -> Self {
        let (exit, details) = details(name, result);
        let status = match exit {
            0 if details["outcome"] == "no-work" => Status::NoWork,
            0 => Status::Passed,
            1 | 2 if name == "check" => Status::Failed,
            1 => Status::Failed,
            130 => Status::Interrupted,
            _ => Status::CouldNotRun,
        };
        let mut row = Self::new(step, status, elapsed, None);
        if status.passes() {
            row.lines = passing_lines(step, &details);
        }
        row.details = Some(details);
        row
    }

    /// This rung's row joined with the row of its command units, which the test runner ran: the
    /// worse status is the rung's, and their report goes under `commands`. They ran after the
    /// rung's own checks and their time counts from the rung's start, so the joined row takes it.
    pub(in crate::commands::ladder) fn with_commands(mut self, commands: Row) -> Self {
        self.status = self.status.worse(commands.status);
        self.elapsed_ms = commands.elapsed_ms.or(self.elapsed_ms);
        if let Some(details) = self.details.as_mut() {
            details["commands"] = commands.details.unwrap_or(Value::Null);
        }
        self.lines.extend(commands.lines);
        self
    }

    pub(in crate::commands::ladder) fn attach_temp(
        &mut self,
        usage: &fastgate_queue::launch::TempUsage,
    ) -> Result<(), Failure> {
        if let Some(details) = self
            .details
            .as_mut()
            .filter(|doc| doc.get("targets").is_some())
        {
            details["tmpfs"] = serde_json::to_value(usage).map_err(|why| fault(why.to_string()))?;
        }
        Ok(())
    }

    pub(super) fn skipped(step: Step) -> Self {
        Self {
            step,
            status: Status::NotRun,
            elapsed_ms: None,
            details: None,
            lines: Vec::new(),
            write_bytes: None,
            cpu_ms: None,
        }
    }
}

/// The rows of the checks in a step's own report, and in that of its command units.
pub(super) fn ended(details: &Value) -> impl Iterator<Item = &Value> {
    let own = rows(details, "units").chain(rows(details, "targets"));
    own.chain(rows(&details["commands"], "targets"))
}

/// What a green step tells beside its result: how far its tools looked, and why each check of it ran
/// that a stored pass could have answered.
fn passing_lines(step: Step, details: &Value) -> Vec<String> {
    use crate::commands::native_check::coverage;
    let mut lines: Vec<String> = rows(details, "units").flat_map(unit_lines).collect();
    lines.extend(ran_lines(details));
    let credited = details.get("lint_credit").cloned();
    if let Some(credited) = credited.and_then(|said| serde_json::from_value(said).ok()) {
        lines.extend(told(&coverage::credit_text(step.name(), &credited)));
    }
    let waived = details.get("waived").cloned();
    if let Some(waived) = waived.and_then(|said| serde_json::from_value::<Vec<_>>(said).ok()) {
        let count = details["waived_count"]
            .as_u64()
            .map_or(waived.len(), |n| n as usize);
        lines.extend(told(&coverage::waived_text(step.name(), &waived, count)));
    }
    lines
}

/// The lines of `text`, each without its indent.
fn told(text: &str) -> impl Iterator<Item = String> + '_ {
    let lines = text.lines().map(str::trim);
    lines.filter(|line| !line.is_empty()).map(str::to_owned)
}

fn unit_lines(unit: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(name) = unit["name"].as_str().map(verdict::single_line) else {
        return lines;
    };
    if let (Some(tool), Some(checked), Some(unknown)) = (
        unit["tool"].as_str(),
        unit["checked"].as_u64(),
        unit["unknown"].as_u64(),
    ) {
        let files = unknown_text(tool, checked as usize, unknown as usize);
        lines.push(format!("{name}{files}"));
    }
    if let Some(cached) = unit["cached"].as_u64() {
        lines.push(format!("{name}: {}", from_cache(cached)));
    }
    if let Some(folder) = unit["waited_for_build_in"].as_str() {
        let waited = format!("{name} waited for another Cargo build in {folder}");
        lines.push(verdict::single_line(&waited));
    }
    let soft = rows(unit, "findings").filter(|found| found["level"] == "warning");
    let soft = soft.count();
    if soft > 0 {
        lines.push(format!("{name}: tool warnings: {soft}, see `--json`"));
    }
    lines
}

/// The most names one line of [`ran_lines`] gives.
const NAMED: usize = 3;

/// Why each target and unit of a green step ran although a stored pass could have answered it: one
/// line for each reason, because one cause, such as a changed variable, often reaches them all.
fn ran_lines(details: &Value) -> Vec<String> {
    let mut reasons: Vec<(&str, Vec<String>)> = Vec::new();
    for row in rows(details, "targets").chain(rows(details, "units")) {
        let why = row["cache"]["why"]
            .as_str()
            .and_then(|why| why.lines().next());
        let (Some(name), Some(why)) = (row["name"].as_str(), why) else {
            continue;
        };
        if row["reused"]["origin"].is_string() {
            continue;
        }
        let name = verdict::single_line(name);
        match reasons.iter_mut().find(|(known, _)| *known == why) {
            Some((_, names)) => names.push(name),
            None => reasons.push((why, vec![name])),
        }
    }
    let line = |(why, names): (&str, Vec<String>)| {
        let more = names.len().saturating_sub(NAMED);
        let more = (more > 0).then(|| format!(" and {more} more"));
        let named = names[..names.len().min(NAMED)].join(", ");
        let why = verdict::single_line(why);
        format!("{named}{} ran: {why}", more.unwrap_or_default())
    };
    reasons.into_iter().map(line).collect()
}

fn details(name: &str, outcome: Result<Outcome, Failure>) -> (u8, Value) {
    let printed = match outcome {
        Ok(outcome) => emit::bounded_result(true, name, outcome, emit::JOB_REPORT_LIMIT),
        Err(failure) => Ok(emit::result(true, name, Err(failure))),
    };
    let parsed = printed.and_then(|printed| {
        serde_json::from_str::<Value>(&printed.stdout)
            .map(|value| (printed.exit, value))
            .map_err(std::io::Error::other)
    });
    parsed.unwrap_or_else(|error| {
        let why = fault(format!(
            "the report of the run's {name} part could not be read ({error})"
        ));
        let (diagnostics, exit) = (why.diagnostics(), why.exit_code());
        (3, emit::diagnostics_envelope(name, &diagnostics, exit))
    })
}
