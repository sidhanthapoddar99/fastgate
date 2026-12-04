//! The public ladder verdict and the private report verified by the supervisor.

use super::{Lane, plan::Mode, supervisor::fault};
use crate::frame::{
    emit::{self, Printed},
    spec::{Failure, Outcome},
};
use crate::runview::verdict;
use fastgate_diag::{Diagnostic, render};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::time::Instant;
use std::{path::PathBuf, time::Duration};

mod insights;
mod timing;

#[cfg(test)]
mod tests;

pub(super) const REPORT_LIMIT: usize = 4 * emit::JOB_REPORT_LIMIT;
const RUNGS: [&str; 4] = ["lint", "typecheck", "test", "check"];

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

    pub(super) fn stops(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Report {
    mode: String,
    base_ref: Option<String>,
    pub(super) base: Option<String>,
    pub(super) root: Option<PathBuf>,
    pub(super) lease: Option<String>,
    pub(super) rungs: [Row; 4],
    pub(super) lane: Option<Lane>,
    failure: Option<u8>,
    diagnostics: Vec<Value>,
    #[serde(skip)]
    pub(super) phases: Option<super::all_hit::Phases>,
    #[serde(skip)]
    insights: Option<fastgate_status::insights::Snapshot>,
    #[serde(skip)]
    insight_memory: Vec<fastgate_status::insights::MemorySample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) leaf_insight_memory: Vec<fastgate_status::insights::MemorySample>,
    #[serde(default)]
    pub(super) segment_maintenance: bool,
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
            elapsed_ms: Some(elapsed.as_millis().try_into().unwrap_or(u64::MAX)),
            details,
            text,
        }
    }

    pub(super) fn outcome(name: &str, result: Result<Outcome, Failure>, elapsed: Duration) -> Self {
        let human = result.as_ref().ok().map_or("", |outcome| outcome.parts().0);
        let mut text = if human.len() <= emit::JOB_REPORT_LIMIT / 2 {
            human.to_owned()
        } else {
            String::new()
        };
        let (exit, details) = details(name, result);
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
        }
        if name == "typecheck" && status == Status::Passed {
            for note in details["cache"].as_array().into_iter().flatten() {
                if let Some(why) = note["why"]
                    .as_str()
                    .filter(|why| why.starts_with("reused Clippy pass from "))
                {
                    let target = note["target"].as_str().unwrap_or_default();
                    text.push_str(&format!("  {target}: {why}\n"));
                }
            }
        }
        if name == "run" && status == Status::Failed {
            test_failure(&details, &mut text);
        }
        if let Some(path) = details["hook_log"].as_str() {
            use std::fmt::Write;
            let _ = writeln!(text, "  gate-check log: {}", verdict::single_line(path));
        }
        text.extend(
            details["diagnostics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|diagnostic| diagnostic["rendered"].as_str()),
        );
        Self::new(status, elapsed, Some(details), text)
    }

    fn skipped() -> Self {
        Self {
            status: Status::NotRun,
            elapsed_ms: None,
            details: None,
            text: String::new(),
        }
    }

    fn ran_fresh(&self, group: &str) -> bool {
        insights::fresh(self, group).next().is_some()
    }
}

fn test_failure(details: &Value, text: &mut String) {
    use crate::runview::failures;
    use std::fmt::Write as _;

    if let Some(failure) = failures::first_reported(details) {
        let label = format!("{} / {}", failure.target, failure.case);
        let _ = writeln!(text, "  failed case {}", verdict::single_line(&label));
        if !failure.log.is_empty() {
            let _ = writeln!(text, "  log: {}", verdict::single_line(&failure.log));
        }
    } else if let Some(log) = verdict::first_failed_build(details)
        .map(|(_, log)| log)
        .or_else(|| {
            details["steps"].as_array()?.iter().find_map(|step| {
                (step["passed"] == false)
                    .then(|| step["log"].as_str())
                    .flatten()
            })
        })
    {
        let _ = writeln!(text, "  log: {}", verdict::single_line(log));
    }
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
        let detail = emit::result(true, name, Err(why));
        (
            3,
            serde_json::from_str(&detail.stdout).expect("the frame emits valid JSON"),
        )
    })
}

impl Report {
    pub(super) fn new(mode: &Mode<'_>) -> Self {
        Self {
            mode: mode.name().into(),
            base_ref: mode.reference().map(str::to_owned),
            base: None,
            root: None,
            lease: None,
            rungs: std::array::from_fn(|_| Row::skipped()),
            lane: None,
            failure: None,
            diagnostics: Vec::new(),
            phases: None,
            insights: None,
            insight_memory: Vec::new(),
            leaf_insight_memory: Vec::new(),
            segment_maintenance: false,
            show_insights: false,
            measured_insight_work: false,
        }
    }

    pub(super) fn refused(mut self, error: Failure) -> Self {
        self.failure = Some(3);
        self.add(error.0);
        self
    }

    /// Every rung could not run, each for the same reason: the gate had no checkout to run in.
    pub(super) fn unanswered(mut self, unanswered: super::git_target::Unanswered) -> Self {
        let details = json!({ "why": unanswered.why });
        for row in &mut self.rungs {
            let text = format!("  {}\n", unanswered.why);
            *row = Row::new(
                Status::CouldNotRun,
                Duration::ZERO,
                Some(details.clone()),
                text,
            );
        }
        self.refused(unanswered.diagnostic.into())
    }

    pub(super) fn interrupted(&mut self) {
        self.failure = Some(130);
        self.add([Diagnostic::error(
            &fastgate_diag::codes::queue::CANCELLED,
            "the gate was interrupted",
        )]);
    }

    pub(super) fn interrupt_worker(&mut self) {
        self.interrupted();
        for row in &mut self.rungs {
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
        if let Some(exit) = self.failure {
            return exit;
        }
        let mut exit = 0;
        let rungs = self.lane.map_or(0..RUNGS.len(), Lane::rungs);
        for rung in &self.rungs[rungs] {
            if rung.status.stops() {
                return rung.status.exit().expect("a stopping rung has an exit");
            }
            if !matches!(rung.status, Status::Passed | Status::NoWork) {
                exit = 3;
            }
        }
        exit
    }

    pub(super) fn complete_lane(
        &mut self,
        worker: Self,
        lane: Lane,
        exit: u8,
    ) -> Result<(), Failure> {
        if worker.mode != self.mode
            || worker.base_ref != self.base_ref
            || worker.root != self.root
            || worker.base != self.base
            || worker.lease != self.lease
            || worker.lane != Some(lane)
            || worker.exit() != exit
            || !worker.valid_order(lane)
        {
            return Err(fault(
                "the gate worker's report contradicts its launch or exit",
            ));
        }
        for (index, row) in worker.rungs.into_iter().enumerate() {
            if lane.rungs().contains(&index) {
                self.rungs[index] = row;
            }
        }
        self.diagnostics.extend(worker.diagnostics);
        self.segment_maintenance |= worker.segment_maintenance;
        if lane == Lane::Suite {
            self.insight_memory
                .extend(worker.leaf_insight_memory.into_iter().take(128));
        }
        self.failure = worker.failure;
        Ok(())
    }

    pub(super) fn stops(&self) -> bool {
        self.failure.is_some() || self.rungs.iter().any(|rung| rung.status.stops())
    }

    /// Whether any verified worker result describes work beyond cached credit and config checks.
    pub(super) fn ran_work(&self) -> bool {
        let [lint, typecheck, test, check] = &self.rungs;
        [lint, typecheck].iter().any(|row| row.ran_fresh("units"))
            || test.ran_fresh("targets")
            || test.details.as_ref().is_some_and(|details| {
                details["steps"].as_array().is_some_and(|steps| {
                    steps.iter().any(|step| {
                        step["passed"] == true
                            || step["wall_ms"].as_f64().is_some_and(|ms| ms > 0.0)
                    })
                })
            })
            || check
                .details
                .as_ref()
                .is_some_and(|details| details["hook_body_ms"].is_u64())
    }

    fn valid_order(&self, lane: Lane) -> bool {
        let mut stopped = false;
        let mut skipped = false;
        for (index, row) in self.rungs.iter().enumerate() {
            if !lane.rungs().contains(&index) {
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
        let encode = |report: &Self| {
            serde_json::to_value(report)
                .map_err(std::io::Error::other)
                .and_then(|value| emit::bounded_json(&value, REPORT_LIMIT))
        };
        let stdout = match encode(&self) {
            Err(_) if !self.leaf_insight_memory.is_empty() => {
                self.leaf_insight_memory.clear();
                encode(&self)
            }
            result => result,
        }
        .map_err(|error| fault(error.to_string()))?;
        Ok(printed(self.exit(), stdout, String::new()))
    }

    pub(super) fn publish(mut self, json: bool, warnings: Vec<Diagnostic>) -> Outcome {
        let start = Instant::now();
        self.add(warnings);
        let exit = self.exit();
        if json {
            let rungs: Vec<_> = RUNGS
                .iter()
                .zip(&self.rungs)
                .map(|(name, rung)| {
                    json!({
                        "name": name, "status": rung.status, "exit_code": rung.status.exit(),
                        "elapsed_ms": rung.elapsed_ms, "details": rung.details,
                    })
                })
                .collect();
            let mut document: Value =
                serde_json::from_str(&emit::document("gate", exit, &Map::new(), &[], &[]))
                    .expect("the frame emits valid JSON");
            document["diagnostics"] = json!(self.diagnostics);
            document["mode"] = json!(self.mode);
            document["base_ref"] = json!(self.base_ref);
            document["base"] = json!(self.base);
            document["root"] = json!(self.root);
            document["lease"] = json!(self.lease);
            document["cross_checkout_credits"] = json!(self.cross_checkout_credits());
            document["rungs"] = json!(rungs);
            if let Some(suggestions) = self
                .insights
                .as_ref()
                .and_then(crate::commands::insights::suggestions)
            {
                document["insights"] = json!(suggestions);
            }
            return printed(
                exit,
                timing::document(&document, self.phases, start) + "\n",
                String::new(),
            );
        }
        let mut text = String::new();
        use std::fmt::Write;
        for (name, rung) in RUNGS.iter().zip(&self.rungs) {
            let status = json!(rung.status);
            let _ = writeln!(
                text,
                "{name}: {}",
                status.as_str().expect("rung status is text")
            );
            text.push_str(&rung.text);
        }
        let cross_checkout_credits = self.cross_checkout_credits();
        if cross_checkout_credits != 0 {
            let _ = writeln!(text, "{cross_checkout_credits} verified passes from other worktrees");
        }
        let verdict = match exit {
            0 => "passed",
            1 => "failed",
            130 => "was interrupted",
            _ => "could not run in full",
        };
        let _ = writeln!(text, "fastgate gate {verdict} (exit {exit})");
        if self.show_insights
            && let Some(snapshot) = &self.insights
        {
            text.push_str(&crate::commands::insights::text(snapshot));
        }
        let errors = self
            .diagnostics
            .iter()
            .filter_map(|diag| diag["rendered"].as_str())
            .collect();
        printed(exit, text, errors)
    }

    fn cross_checkout_credits(&self) -> u64 {
        self.rungs.iter().filter_map(|row| row.details.as_ref())
            .filter_map(|details| details["cache"].as_array())
            .flatten()
            .filter_map(|note| note["cross_checkout_credits"].as_u64())
            .sum()
    }
}

fn printed(exit: u8, stdout: String, stderr: String) -> Outcome {
    Outcome::supervised(Printed {
        exit,
        stdout,
        stderr,
        signal: None,
        run_document: None,
    })
}
