//! What one rung of the gate says of itself.

use super::Step;
use crate::commands::gate::supervisor::fault;
use crate::frame::{
    emit::{self, Printed},
    events,
    spec::{Failure, Outcome},
};
use crate::runview::{rows, verdict};
use fastgate_diag::findings::report::{from_cache, unknown_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::commands::gate) enum Status {
    Passed,
    Failed,
    CouldNotRun,
    Interrupted,
    NoWork,
    NotRun,
}

/// Whether a rung's status, as the report names it, lets the gate pass: a rung that passed, or one
/// that had nothing to check.
pub(in crate::commands) fn passing_status(name: &str) -> bool {
    serde_json::from_value::<Status>(serde_json::Value::String(name.to_owned()))
        .is_ok_and(Status::passes)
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
    pub(in crate::commands::gate) fn passes(self) -> bool {
        self.exit() == Some(0)
    }

    /// Whether the gate ends with this rung. One that goes on after a failure ends only when it is
    /// interrupted.
    pub(in crate::commands::gate) fn stops(self, goes_on: bool) -> bool {
        self == Self::Interrupted || (self == Self::Failed && !goes_on)
    }

    /// Whether the rung ended, and with nothing that stops the gate.
    pub(super) fn lets_the_next_run(self, goes_on: bool) -> bool {
        self != Self::NotRun && !self.stops(goes_on)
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
pub(in crate::commands::gate) struct Row {
    pub(in crate::commands::gate) step: Step,
    pub(in crate::commands::gate) status: Status,
    pub(super) elapsed_ms: Option<u64>,
    pub(super) details: Option<Value>,
    pub(super) text: String,
    /// What the step's processes wrote, where the system counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::commands::gate) write_bytes: Option<u64>,
}

impl Row {
    pub(in crate::commands::gate) fn new(
        step: Step,
        status: Status,
        elapsed: Duration,
        details: Option<Value>,
        text: String,
    ) -> Self {
        Self {
            step,
            status,
            elapsed_ms: Some(fastgate_base::time::millis(elapsed)),
            details,
            text,
            write_bytes: None,
        }
    }

    /// Makes the rung a failed one for the targets in `failed`, which `text` names. How long it
    /// took, and how the rest of it ended, is known only when it had told so.
    pub(super) fn failed_before_stop(&mut self, text: &str, failed: Value) {
        self.status = Status::Failed;
        self.text.push_str(text);
        let told = self.details.take().and_then(|told| match told {
            Value::Object(told) => Some(told),
            _ => None,
        });
        let mut details = told.unwrap_or_default();
        details.insert("failed_before_stop".into(), failed);
        self.details = Some(Value::Object(details));
    }

    /// The row of `step`, whose own checks ended with `result`.
    pub(in crate::commands::gate) fn outcome(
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
    pub(in crate::commands::gate) fn commands(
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
        let human = result.as_ref().ok().map_or("", |outcome| outcome.parts().0);
        let mut text = if human.len() <= emit::JOB_REPORT_LIMIT / 2 {
            human.to_owned()
        } else {
            String::new()
        };
        let (exit, mut details) = details(name, result);
        let status = match exit {
            0 if details["outcome"] == "no-work" => Status::NoWork,
            0 => Status::Passed,
            1 | 2 if name == "check" => Status::Failed,
            1 => Status::Failed,
            130 => Status::Interrupted,
            _ => Status::CouldNotRun,
        };
        if matches!(status, Status::Passed | Status::NoWork) {
            text.clear();
            unit_text(&mut text, &details);
            passing_text(&mut text, name, &details);
        }
        let stopped = matches!(status, Status::Failed | Status::CouldNotRun);
        if name == "run" && stopped && details["targets"].is_array() {
            text = test_result(&mut details, exit, elapsed);
        } else {
            // A rung with no unit also names itself on the verdict line; its error says the fix.
            let said = rows(&details, "diagnostics");
            text.extend(said.filter_map(|diagnostic| diagnostic["rendered"].as_str()));
        }
        Self::new(step, status, elapsed, Some(details), text)
    }

    /// This rung's row joined with the row of its command units, which the test runner ran: the
    /// worse status is the rung's, and their report goes under `commands`. They ran after the
    /// rung's own checks and their time counts from the rung's start, so the joined row takes it.
    pub(in crate::commands::gate) fn with_commands(mut self, commands: Row) -> Self {
        self.status = self.status.worse(commands.status);
        self.elapsed_ms = commands.elapsed_ms.or(self.elapsed_ms);
        if let Some(details) = self.details.as_mut() {
            details["commands"] = commands.details.unwrap_or(Value::Null);
        }
        if !commands.text.is_empty() {
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            self.text.push_str(&commands.text);
        }
        self
    }

    pub(in crate::commands::gate) fn attach_temp(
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
            text: String::new(),
            write_bytes: None,
        }
    }
}

fn passing_text(text: &mut String, name: &str, details: &Value) {
    use std::fmt::Write as _;
    for target in rows(details, "targets").chain(rows(details, "units")) {
        if let (Some(name), Some(origin)) =
            (target["name"].as_str(), target["reused"]["origin"].as_str())
        {
            let _ = writeln!(
                text,
                "  {} reused from {}",
                verdict::single_line(name),
                verdict::single_line(origin)
            );
        }
    }
    text.push_str(&ran_text(details));
    let untested = crate::runview::untested::lines(details);
    text.extend(untested.iter().map(|line| format!("  {line}\n")));
    let credited = details.get("lint_credit").cloned();
    if let Some(credited) = credited.and_then(|said| serde_json::from_value(said).ok()) {
        let said = crate::commands::native_check::coverage::credit_text(name, &credited);
        text.push_str(&said);
    }
    let waived = details.get("waived").cloned();
    if let Some(waived) = waived.and_then(|said| serde_json::from_value::<Vec<_>>(said).ok()) {
        let count = details["waived_count"]
            .as_u64()
            .map_or(waived.len(), |n| n as usize);
        let said = crate::commands::native_check::coverage::waived_text(name, &waived, count);
        text.push_str(&said);
    }
}

fn unit_text(text: &mut String, details: &Value) {
    use std::fmt::Write as _;
    for unit in rows(details, "units") {
        if let (Some(name), Some(tool), Some(checked), Some(unknown)) = (
            unit["name"].as_str(),
            unit["tool"].as_str(),
            unit["checked"].as_u64(),
            unit["unknown"].as_u64(),
        ) {
            let name = verdict::single_line(name);
            let files = unknown_text(tool, checked as usize, unknown as usize);
            let _ = writeln!(text, "  {name}{files}");
        }
        if let (Some(name), Some(cached)) = (unit["name"].as_str(), unit["cached"].as_u64()) {
            let name = verdict::single_line(name);
            let _ = writeln!(text, "  {name}: {}", from_cache(cached));
        }
    }
}

/// The most names one line of [`ran_text`] gives.
const NAMED: usize = 3;

/// Why each target and unit of a green rung ran although a stored pass could have answered it: one
/// line for each reason, because one cause, such as a changed variable, often reaches them all.
fn ran_text(details: &Value) -> String {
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
        format!("  {named}{} ran: {why}\n", more.unwrap_or_default())
    };
    reasons.into_iter().map(line).collect()
}

/// The test step's result as `run` prints it.
fn test_result(details: &mut Value, exit: u8, elapsed: Duration) -> String {
    if let Some(object) = details.as_object_mut() {
        // The gate prints `only_when_asked` once for the whole gate.
        object.remove("only_when_asked");
    }
    let mut printed = Printed::new(exit, String::new(), String::new());
    let elapsed_ms = fastgate_base::time::millis(elapsed);
    verdict::add(&mut printed, details, elapsed_ms, None, events::Mode::Agent);
    // The gate prints no diagnostic of the step anywhere else, and names its log itself.
    let says = events::Says {
        notes: true,
        ..events::Says::default()
    };
    events::agent_result(details, events::MAX_OUTPUT, says)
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
            "the report of the gate's {name} part could not be read ({error})"
        ));
        let (diagnostics, exit) = (why.diagnostics(), why.exit_code());
        (3, emit::diagnostics_envelope(name, &diagnostics, exit))
    })
}
