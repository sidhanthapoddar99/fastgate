//! The public ladder verdict and the private report verified by the supervisor.

use super::{plan::Mode, supervisor::fault};
use crate::frame::render;
use crate::frame::{
    emit::{self, Printed},
    events,
    spec::{Failure, Outcome},
};
use crate::runview::{rows, verdict};
use fastgate_diag::{Diagnostic, findings::report::from_cache};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

mod costs;
mod day_old;
mod insights;
mod publish;
mod timing;
mod vulnerabilities;

pub(super) use day_old::{Again, DayOld};
pub(super) use publish::Kept;

#[cfg(test)]
mod tests;

pub(super) const REPORT_LIMIT: usize = 4 * emit::JOB_REPORT_LIMIT;
/// The test step's place among the gate's steps.
pub(super) const TESTS: usize = 2;
/// The gate's rungs, in the order they run and its report lists them.
pub(in crate::commands) const RUNGS: [&str; 4] = ["lint", "typecheck", "test", "check"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Status {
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
    fn exit(self) -> Option<u8> {
        match self {
            Self::Passed | Self::NoWork => Some(0),
            Self::Failed => Some(1),
            Self::CouldNotRun => Some(3),
            Self::Interrupted => Some(130),
            Self::NotRun => None,
        }
    }

    /// Whether it lets the gate pass: a rung that passed, or one that had nothing to check.
    pub(super) fn passes(self) -> bool {
        self.exit() == Some(0)
    }

    pub(super) fn stops(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted)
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
pub(super) struct Report {
    mode: String,
    base_ref: Option<String>,
    pub(super) base: Option<String>,
    pub(super) root: Option<PathBuf>,
    pub(super) lease: Option<String>,
    /// The commit `--exact` named, set only once the checkout was exactly that commit both before
    /// the first rung and after the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) exact: Option<String>,
    pub(super) rungs: [Row; 4],
    failure: Option<u8>,
    diagnostics: Vec<Value>,
    #[serde(skip)]
    insights: Option<fastgate_analytics::insights::Snapshot>,
    #[serde(skip)]
    insight_memory: Vec<fastgate_analytics::insights::MemorySample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) leaf_insight_memory: Vec<fastgate_analytics::insights::MemorySample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending_timings: Option<crate::runview::record::Pending>,
    /// The worker's stages, for the supervisor's record of where the time went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trace: Option<fastgate_base::trace::TracePacket>,
    /// Why the stages are not whole.
    #[serde(skip)]
    lost_stages: Option<&'static str>,
    #[serde(skip)]
    pub(super) origin: Option<crate::runview::costs::Origin>,
    /// Where the gate's log and report are kept, once it has an ID.
    #[serde(skip)]
    pub(super) kept: Option<Kept>,
    /// The short ID of the gate's record, once its costs are known.
    short_id: Option<String>,
    /// What a check of the project's packages needs, once the gate knows its project.
    #[serde(skip)]
    pub(super) packages: Option<crate::commands::vulnerabilities::Project>,
    /// What the gate answered from the passes of targets that always run.
    #[serde(skip)]
    pub(super) day_old: Option<DayOld>,
    /// Which targets that always run ran although a pass would answer for them.
    #[serde(skip)]
    pub(super) again: Option<Again>,
    #[serde(skip)]
    judged: Option<crate::commands::vulnerabilities::Judged>,
    /// What the verdict line says of a Rust other than the pinned one.
    #[serde(skip)]
    pub(super) other_rust: Vec<String>,
    #[serde(skip)]
    show_insights: bool,
    #[serde(skip)]
    measured_insight_work: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Row {
    pub(super) status: Status,
    elapsed_ms: Option<u64>,
    details: Option<Value>,
    text: String,
    /// What the step's processes wrote, where the system counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) write_bytes: Option<u64>,
}

impl Row {
    pub(super) fn new(
        status: Status,
        elapsed: Duration,
        details: Option<Value>,
        text: String,
    ) -> Self {
        Self {
            status,
            elapsed_ms: Some(fastgate_base::time::millis(elapsed)),
            details,
            text,
            write_bytes: None,
        }
    }

    pub(super) fn outcome(name: &str, result: Result<Outcome, Failure>, elapsed: Duration) -> Self {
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
            use std::fmt::Write as _;
            for unit in rows(&details, "units") {
                if let (Some(name), Some(cached)) = (unit["name"].as_str(), unit["cached"].as_u64())
                {
                    let name = verdict::single_line(name);
                    let _ = writeln!(text, "  {name}: {}", from_cache(cached));
                }
            }
            for target in rows(&details, "targets").chain(rows(&details, "units")) {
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
            text.push_str(&ran_text(&details));
            let credited = details.get("lint_credit").cloned();
            if let Some(credited) = credited.and_then(|said| serde_json::from_value(said).ok()) {
                let said = crate::commands::native_check::coverage::credit_text(name, &credited);
                text.push_str(&said);
            }
            let waived = details.get("waived").cloned();
            if let Some(waived) =
                waived.and_then(|said| serde_json::from_value::<Vec<_>>(said).ok())
            {
                let said = crate::commands::native_check::coverage::waived_text(name, &waived);
                text.push_str(&said);
            }
        }
        let stopped = matches!(status, Status::Failed | Status::CouldNotRun);
        if name == "run" && stopped && details["targets"].is_array() {
            text = test_result(&mut details, exit, elapsed);
        } else {
            // A rung with no unit also names itself on the verdict line; its error says the fix.
            let said = rows(&details, "diagnostics");
            text.extend(said.filter_map(|diagnostic| diagnostic["rendered"].as_str()));
        }
        Self::new(status, elapsed, Some(details), text)
    }

    /// This rung's row joined with the row of its command units, which the test runner ran: the
    /// worse status is the rung's, and their report goes under `commands`. They ran after the
    /// rung's own checks and their time counts from the rung's start, so the joined row takes it.
    pub(super) fn with_commands(mut self, commands: Row) -> Self {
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

    pub(super) fn attach_temp(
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

    fn skipped() -> Self {
        Self {
            status: Status::NotRun,
            elapsed_ms: None,
            details: None,
            text: String::new(),
            write_bytes: None,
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
    let mut printed = Printed::new(exit, String::new(), String::new());
    let elapsed_ms = fastgate_base::time::millis(elapsed);
    verdict::add(&mut printed, details, elapsed_ms, None, events::Mode::Agent);
    events::agent_result(details, events::MAX_OUTPUT, None)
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
            "the {name} rung's report could not be read ({error})"
        ));
        let (diagnostics, exit) = (why.diagnostics(), why.exit_code());
        (3, emit::diagnostics_envelope(name, &diagnostics, exit))
    })
}

impl Report {
    /// Whether the gate is green and its worker ran every target of `targets` itself.
    pub(super) fn ran_fresh(&self, targets: &[String]) -> bool {
        let tests = self.rungs[2].details.as_ref();
        let ran = |name: &String| {
            let found = tests.and_then(|details| {
                rows(details, "targets").find(|target| target["name"] == name.as_str())
            });
            found.is_some_and(crate::commands::run::used_all)
        };
        self.exit() == 0 && !targets.is_empty() && targets.iter().all(ran)
    }

    pub(super) fn new(mode: &Mode<'_>) -> Self {
        Self {
            mode: mode.name().into(),
            base_ref: mode.reference().map(str::to_owned),
            base: None,
            root: None,
            lease: None,
            exact: None,
            rungs: std::array::from_fn(|_| Row::skipped()),
            failure: None,
            diagnostics: Vec::new(),
            insights: None,
            insight_memory: Vec::new(),
            leaf_insight_memory: Vec::new(),
            pending_timings: None,
            trace: None,
            lost_stages: None,
            origin: None,
            kept: None,
            short_id: None,
            packages: None,
            day_old: None,
            again: None,
            judged: None,
            other_rust: Vec::new(),
            show_insights: false,
            measured_insight_work: false,
        }
    }

    pub(super) fn refused(mut self, error: Failure) -> Self {
        self.failure = Some(3);
        // The packages of a tree that is not the one asked for answer nothing.
        self.judged = None;
        self.add(error.0);
        self
    }

    pub(super) fn interrupted(&mut self) {
        self.failure = Some(130);
        self.add([Diagnostic::error(
            &fastgate_diag::codes::queue::CANCELLED,
            "the gate was interrupted",
        )]);
    }

    fn was_interrupted(&self) -> bool {
        self.ladder_exit() == 130
    }

    pub(super) fn interrupt_worker(&mut self) {
        self.interrupted();
        let rungs = self.requested_rungs();
        for row in &mut self.rungs[rungs] {
            if row.status.stops() {
                break;
            }
            if row.status == Status::NotRun {
                *row = Row::new(Status::Interrupted, Duration::ZERO, None, String::new());
                break;
            }
        }
    }

    pub(super) fn exit(&self) -> u8 {
        self.with_packages(self.ladder_exit())
    }

    /// The exit by the rungs alone.
    fn ladder_exit(&self) -> u8 {
        if let Some(exit) = self.failure {
            // A later refusal cannot erase a verified red rung and allow a replay.
            return if exit == 3 && self.rungs.iter().any(|row| row.status == Status::Failed) {
                1
            } else {
                exit
            };
        }
        let mut exit = 0;
        for rung in &self.rungs[self.requested_rungs()] {
            if rung.status.stops() {
                return rung.status.exit().expect("a stopping rung has an exit");
            }
            if !matches!(rung.status, Status::Passed | Status::NoWork) {
                exit = 3;
            }
        }
        exit
    }

    pub(super) fn requested_rungs(&self) -> std::ops::Range<usize> {
        if self.mode == "test" {
            2..3
        } else {
            0..RUNGS.len()
        }
    }

    pub(super) fn complete_worker(&mut self, worker: Self, exit: u8) -> Result<(), Failure> {
        if worker.mode != self.mode
            || worker.base_ref != self.base_ref
            || worker.root != self.root
            || worker.base != self.base
            || worker.lease != self.lease
            || worker.exit() != exit
            || !worker.valid_order()
        {
            return Err(fault(
                "the gate worker's report contradicts its launch or exit",
            ));
        }
        self.rungs = worker.rungs;
        self.diagnostics.extend(worker.diagnostics);
        self.insight_memory
            .extend(worker.leaf_insight_memory.into_iter().take(128));
        self.failure = worker.failure;
        self.pending_timings = worker.pending_timings;
        match worker.trace {
            Some(trace) => {
                fastgate_base::trace::merge(trace);
                self.lost_stages = None;
            }
            None => self.lost_stages = Some("the gate worker's stages did not fit its report"),
        }
        Ok(())
    }

    fn valid_order(&self) -> bool {
        let requested = self.requested_rungs();
        let mut stopped = false;
        let mut skipped = false;
        for (index, row) in self.rungs.iter().enumerate() {
            if !requested.contains(&index) {
                if row.status != Status::NotRun {
                    return false;
                }
                continue;
            }
            if (stopped || skipped) && row.status != Status::NotRun {
                return false;
            }
            skipped |= row.status == Status::NotRun;
            stopped |= row.status.stops();
        }
        !skipped || stopped || self.failure.is_some()
    }

    pub(super) fn add(&mut self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        self.diagnostics.extend(
            diagnostics
                .into_iter()
                .map(|diag| json!(render::json(&diag))),
        );
    }

    pub(super) fn worker(mut self, warnings: Vec<Diagnostic>) -> Result<Outcome, Failure> {
        self.add(warnings);
        self.trace = Some(fastgate_base::trace::snapshot());
        let mut encoded = self.encoded(REPORT_LIMIT);
        while encoded.is_err() && self.drop_extra() {
            encoded = self.encoded(REPORT_LIMIT);
        }
        let stdout = encoded.map_err(|error| fault(error.to_string()))?;
        Ok(Outcome::supervised(Printed::new(
            self.exit(),
            stdout,
            String::new(),
        )))
    }

    fn encoded(&self, limit: usize) -> std::io::Result<String> {
        serde_json::to_value(self)
            .map_err(std::io::Error::other)
            .and_then(|value| emit::bounded_json(&value, limit))
    }

    /// Drops one part the verdict does not need, the cheapest to lose first, so a long report
    /// still fits. False when only the verdict is left.
    fn drop_extra(&mut self) -> bool {
        if self.trace.take().is_some() {
            return true;
        }
        if !self.leaf_insight_memory.is_empty() {
            self.leaf_insight_memory.clear();
            return true;
        }
        self.pending_timings.take().is_some()
    }
}
