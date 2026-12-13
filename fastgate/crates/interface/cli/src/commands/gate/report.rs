//! The public ladder verdict and the private report verified by the supervisor.

use super::{plan::Mode, supervisor::fault};
use crate::frame::render;
use crate::frame::{
    emit::{self, Printed},
    spec::{Failure, Outcome},
};
use crate::runview::verdict;
use fastgate_diag::{Diagnostic, findings::report::from_cache};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{path::PathBuf, time::Duration};

mod costs;
mod insights;
mod timing;

#[cfg(test)]
mod tests;

pub(super) const REPORT_LIMIT: usize = 4 * emit::JOB_REPORT_LIMIT;
pub(super) const RUNGS: [&str; 4] = ["lint", "typecheck", "test", "check"];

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
    /// What the gate's lease unit says about its limits, when its backend names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) limits: Option<Value>,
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
            use std::fmt::Write as _;
            for unit in details["units"].as_array().into_iter().flatten() {
                if let (Some(name), Some(cached)) = (unit["name"].as_str(), unit["cached"].as_u64())
                {
                    let name = verdict::single_line(name);
                    let _ = writeln!(text, "  {name}: {}", from_cache(cached));
                }
            }
            for target in details["targets"].as_array().into_iter().flatten() {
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
        }
        if name == "run" && status == Status::Failed {
            test_failure(&details, &mut text);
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
            limits: None,
            failure: None,
            diagnostics: Vec::new(),
            insights: None,
            insight_memory: Vec::new(),
            leaf_insight_memory: Vec::new(),
            pending_timings: None,
            trace: None,
            lost_stages: None,
            origin: None,
            show_insights: false,
            measured_insight_work: false,
        }
    }

    pub(super) fn refused(mut self, error: Failure) -> Self {
        self.failure = Some(3);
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
        self.limits = worker.limits;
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
        Ok(printed(self.exit(), stdout, String::new()))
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

    pub(super) fn publish(mut self, json: bool, warnings: Vec<Diagnostic>) -> Outcome {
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
            document["rungs"] = json!(rungs);
            if let Some(limits) = &self.limits {
                document["limits"] = limits.clone();
            }
            if let Some(suggestions) = self
                .insights
                .as_ref()
                .and_then(crate::commands::insights::suggestions)
            {
                document["insights"] = json!(suggestions);
            }
            return printed(
                exit,
                serde_json::to_string_pretty(&document).expect("gate report serializes") + "\n",
                String::new(),
            );
        }
        let mut text = String::new();
        use std::fmt::Write;
        for (name, rung) in RUNGS.iter().zip(&self.rungs) {
            timing::rung(&mut text, name, rung);
            text.push_str(&rung.text);
        }
        let verdict = match exit {
            0 => "passed",
            1 => "failed",
            130 => "was interrupted",
            _ => "could not run in full",
        };
        for line in crate::runview::limits::lines(&json!({ "limits": self.limits })) {
            let _ = writeln!(text, "{line}");
        }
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
