//! What a run of several kinds came to, and the private report of its worker.

use super::supervisor::fault;
use crate::commands::native_check::no_tool::NoTool;
use crate::commands::open_ends::failed::Failed;
use crate::commands::vulnerabilities::Judged;
use crate::frame::render;
use crate::frame::{
    emit::{self, Printed},
    spec::{Ctx, Failure, Outcome},
};
use crate::runview::{
    Picked,
    narrowed::{self, Narrowed, Unreached},
    output,
    record::{self, History, Pending},
    rows,
};
use crate::selection::{asked::Asked, step::Step};
use fastgate_diag::Diagnostic;
use fastgate_queue::Lease;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf, time::Duration};

mod day_old;
mod document;
mod insights;
mod ladder;
mod older;
mod row;
mod secrets;
mod vulnerabilities;

use ladder::Rungs;

pub(super) use crate::runview::not_asked::NotAsked;
pub(super) use day_old::{Again, DayOld};
pub(super) use row::{Row, Status};

#[cfg(test)]
mod tests;

pub(super) const REPORT_LIMIT: usize = 4 * emit::JOB_REPORT_LIMIT;

#[derive(Serialize, Deserialize)]
pub(super) struct Report {
    #[serde(skip)]
    pub(super) reserve: Option<Value>,
    asked: Asked,
    /// The command that runs one check again when its name follows.
    #[serde(skip)]
    rerun: String,
    /// What names the run in the history and in the queue.
    #[serde(skip)]
    pub(super) id: Option<String>,
    pub(super) base: Option<String>,
    pub(super) root: Option<PathBuf>,
    pub(super) lease: Option<String>,
    /// What the queue granted the run.
    #[serde(skip)]
    admission: Option<Value>,
    /// The commit `--exact` named, set only once the checkout was exactly that commit both before
    /// the first rung and after the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) exact: Option<String>,
    pub(super) rungs: Rungs,
    /// Whether `--no-fail-fast` lets the later rungs run after a red one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) goes_on: bool,
    failure: Option<u8>,
    diagnostics: Vec<Value>,
    #[serde(skip)]
    insight_memory: Vec<fastgate_analytics::insights::MemorySample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) leaf_insight_memory: Vec<fastgate_analytics::insights::MemorySample>,
    /// The times of the runs inside the worker, for the one write at the end of the gate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) pending_timings: Vec<Pending>,
    /// The worker's stages, for the supervisor's record of where the time went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trace: Option<fastgate_base::trace::TracePacket>,
    /// Whether the stages of a worker are missing.
    #[serde(skip)]
    lost_stages: bool,
    /// Whose times the run keeps.
    #[serde(skip)]
    pub(super) place: Option<(Home, ProjectId)>,
    /// Why each check of the project did not run, for those that have no row.
    #[serde(skip)]
    left_out: Vec<(String, String)>,
    #[serde(skip)]
    narrowed: Option<Narrowed>,
    /// What the gate answered from the passes of targets that always run.
    #[serde(skip)]
    pub(super) day_old: Option<DayOld>,
    /// Which checks the gate left out because nobody asked for them.
    #[serde(skip)]
    pub(super) not_asked: Option<NotAsked>,
    /// Which targets that always run ran although a pass would answer for them.
    #[serde(skip)]
    pub(super) again: Option<Again>,
    #[serde(skip)]
    packages: Option<Judged>,
    #[serde(skip)]
    secrets: Option<Judged>,
    /// The supervisor inspects the selected checkout once, after the last rung.
    #[serde(skip)]
    pub(super) inspection: Option<Box<Outcome>>,
    /// The code that no tool looked at, which a rung without a check can't tell.
    #[serde(skip)]
    pub(super) no_tool: NoTool,
    /// Set by a gate worker when a check with a service started late and needs a fresh lease
    /// that reserves its service's memory.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) needs_service_reservation: bool,
    /// A supervisor may repeat once after a test passed only on retry.
    #[serde(skip)]
    pub(super) confirmation: Option<crate::commands::run::Confirmation>,
    #[serde(skip)]
    measured_insight_work: bool,
}

impl Report {
    pub(super) fn disk_jobs(&self) -> Option<u32> {
        let details = self.rungs[Step::Test].details.as_ref()?;
        crate::commands::run::gate_disk_jobs(details, self.exit())
    }

    /// Whether the gate is green and its worker ran every target of `targets` itself.
    pub(super) fn ran_fresh(&self, targets: &[String]) -> bool {
        let tests = self.rungs[Step::Test].details.as_ref();
        let ran = |name: &String| {
            let found = tests.and_then(|details| {
                rows(details, "targets").find(|target| target["name"] == name.as_str())
            });
            found.is_some_and(crate::commands::run::used_all)
        };
        self.exit() == 0 && !targets.is_empty() && targets.iter().all(ran)
    }

    pub(super) fn new(asked: Asked, rerun: String) -> Self {
        Self {
            reserve: None,
            asked,
            rerun,
            id: None,
            base: None,
            root: None,
            lease: None,
            admission: None,
            exact: None,
            rungs: Rungs::none_ran(),
            goes_on: false,
            failure: None,
            diagnostics: Vec::new(),
            insight_memory: Vec::new(),
            leaf_insight_memory: Vec::new(),
            pending_timings: Vec::new(),
            trace: None,
            lost_stages: false,
            place: None,
            left_out: Vec::new(),
            narrowed: None,
            packages: None,
            secrets: None,
            day_old: None,
            not_asked: None,
            again: None,
            inspection: None,
            no_tool: NoTool::default(),
            needs_service_reservation: false,
            confirmation: None,
            measured_insight_work: false,
        }
    }

    /// Only a settled test rung can ask for another round. Keep every other fault.
    pub(super) fn confirm(&mut self, config: &fastgate_workspace::config::Config) -> bool {
        let ready = |step: &Step| *step == Step::Test || self.rungs[*step].status.passes();
        let test = &self.rungs[Step::Test];
        if self.confirmation.is_some()
            || self.failure.is_some()
            || test.status != Status::CouldNotRun
            || !self.asked().iter().all(ready)
            || self.diagnostics.iter().any(|d| d["severity"] == "error")
        {
            return false;
        }
        let confirm = |doc| crate::commands::run::Confirmation::of(doc, config);
        let Some(mut check) = test.details.as_ref().and_then(confirm) else {
            return false;
        };
        self.add(std::mem::take(&mut check.warnings));
        self.confirmation = Some(check);
        true
    }

    /// The run works under `lease` from now on.
    pub(super) fn granted(&mut self, lease: &Lease) {
        self.lease = Some(lease.run().to_string());
        self.admission = Some(output::admission(lease));
    }

    /// Drops what a round of the run told that ended without a verdict, before the next one.
    pub(super) fn begin_again(&mut self) {
        self.rungs = Rungs::none_ran();
        (self.lease, self.admission) = (None, None);
        self.lost_stages = false;
        self.needs_service_reservation = false;
    }

    /// Tells what `failed` on its rung in a worker that was stopped before it told. How the rest of
    /// that rung ended is not known.
    pub(super) fn tell_failed(&mut self, failed: &[(Step, Failed)]) {
        for step in self.asked.steps.clone() {
            let own = failed.iter().filter(|(of, _)| *of == step);
            let own: Vec<_> = own.map(|(_, failed)| failed).collect();
            // A rung that could not run to its end can hold a test that had failed before.
            let open = self.rungs[step].status == Status::CouldNotRun || self.may_tell(step);
            if own.is_empty() || !open {
                continue;
            }
            self.rungs[step].failed_before_stop(json!(own));
        }
    }

    /// Whether a rung is known to have failed. No later round of the gate may hide it.
    pub(super) fn is_red(&self) -> bool {
        self.rungs.iter().any(|row| row.status == Status::Failed)
    }

    pub(super) fn refused(mut self, error: Failure) -> Self {
        // A config or a word that means nothing is the caller's to repair. Else the checks could
        // not run, whatever the error says of them.
        self.failure = Some(if error.exit_code() == 2 { 2 } else { 3 });
        // The checks of a different tree answer nothing about the one asked for.
        self.packages = None;
        self.secrets = None;
        self.add(error.0);
        self
    }

    pub(super) fn interrupted(&mut self) {
        self.failure = Some(130);
        self.add([Diagnostic::error(
            &fastgate_diag::codes::queue::CANCELLED,
            "the run was interrupted",
        )]);
    }

    pub(super) fn was_interrupted(&self) -> bool {
        self.ladder_exit() == 130
    }

    pub(super) fn interrupt_worker(&mut self) {
        self.interrupted();
        let next = (self.asked().iter().copied()).find(|step| self.may_tell(*step));
        if let Some(step) = next {
            let (status, none) = (Status::Interrupted, Duration::ZERO);
            self.rungs.tell(Row::new(step, status, none, None));
        }
    }

    pub(super) fn exit(&self) -> u8 {
        let own = self.with_checks(self.ladder_exit());
        match (own, &self.inspection) {
            (0, Some(rules)) => rules.exit_code(true),
            (3, Some(rules)) if rules.exit_code(true) == 1 => 1,
            _ => own,
        }
    }

    /// The exit by the rungs alone.
    fn ladder_exit(&self) -> u8 {
        if let Some(exit) = self.failure {
            // A later refusal cannot erase a verified red rung and allow a replay.
            return if matches!(exit, 2 | 3) && self.is_red() {
                1
            } else {
                exit
            };
        }
        let ended =
            |with: Status| (self.asked().iter()).any(|step| self.rungs[*step].status == with);
        let all_pass = || (self.asked().iter()).all(|step| self.rungs[*step].status.passes());
        if ended(Status::Interrupted) {
            130
        } else if ended(Status::Failed) {
            1
        } else if all_pass() {
            0
        } else {
            3
        }
    }

    /// The steps that this run was asked for.
    pub(super) fn asked(&self) -> &[Step] {
        &self.asked.steps
    }

    /// Whether `step` has no row yet and can have run beside those that are told.
    pub(super) fn may_tell(&self, step: Step) -> bool {
        self.rungs[step].status == Status::NotRun && self.may_run(step)
    }

    fn may_run(&self, step: Step) -> bool {
        self.rungs.may_run(step, self.asked(), self.goes_on)
    }

    pub(super) fn complete_worker(&mut self, worker: Self, exit: u8) -> Result<(), Failure> {
        if worker.asked != self.asked
            || worker.root != self.root
            || worker.base != self.base
            || worker.lease != self.lease
            || worker.goes_on != self.goes_on
            || worker.exit() != exit
            || !worker.holds_together()
        {
            return Err(fault("the worker's report contradicts its launch or exit"));
        }
        self.rungs = worker.rungs;
        self.diagnostics.extend(worker.diagnostics);
        self.insight_memory
            .extend(worker.leaf_insight_memory.into_iter().take(128));
        self.failure = worker.failure;
        self.needs_service_reservation = worker.needs_service_reservation;
        self.pending_timings.extend(worker.pending_timings);
        match worker.trace {
            Some(trace) => {
                fastgate_base::trace::merge(trace);
                self.lost_stages = false;
            }
            None => self.lost_stages = true,
        }
        Ok(())
    }

    /// The worker has started, so the stages are whole only once its own arrive.
    pub(super) fn await_stages(&mut self) {
        self.lost_stages = true;
    }

    /// Says which checks of the project `loaded` the run did not take, once it ended. `tests` is
    /// what it selected of them.
    pub(super) fn narrow(&mut self, loaded: &Loaded, tests: Option<&Picked>) {
        let tests = tests.filter(|_| self.asked().contains(&Step::Test));
        self.left_out = match tests {
            Some(tests) => tests.left_out.clone(),
            None => narrowed::left_out(loaded, &self.asked),
        };
        for (name, why) in &mut self.left_out {
            let target = &loaded.config.model.targets[name];
            let step = Step::of(target.rung);
            if self.asked.takes(step, name, target)
                && let Some(stop) = self.rungs[step].status.left_checks()
            {
                *why = stop.to_owned();
            }
        }
        let steps = self.asked().iter();
        let on: BTreeSet<&String> = (steps.clone())
            .flat_map(|step| self.asked.on(loaded, *step))
            .collect();
        let ran: BTreeSet<&str> = (steps.clone())
            .filter_map(|step| self.rungs[*step].details.as_ref())
            .flat_map(row::ended)
            .filter_map(|row| row["name"].as_str())
            .collect();
        let whole = steps
            .clone()
            .all(|step| self.rungs[*step].status.left_checks().is_none());
        let unreached = whole.then(|| Unreached {
            checks: on
                .iter()
                .filter(|name| !ran.contains(name.as_str()))
                .count(),
            of: on.len(),
        });
        self.narrowed = Narrowed::of(&self.asked, loaded, unreached);
    }

    /// Takes over the times of a worker that was stopped, when `worker` is its report.
    pub(super) fn take_times(&mut self, worker: Self) {
        if worker.lease == self.lease {
            self.pending_timings.extend(worker.pending_timings);
        }
    }

    /// Whether the rows can come from one gate: only rungs that could run did, and one that did not
    /// run has a reason.
    fn holds_together(&self) -> bool {
        let ran = |step: Step| self.rungs[step].status != Status::NotRun;
        let could = |step: &Step| !ran(*step) || self.may_run(*step);
        let stopped = self.rungs.iter().any(|row| row.status.stops(self.goes_on));
        self.rungs.whole()
            && Step::ALL.iter().all(could)
            && (stopped
                || self.failure.is_some()
                || self.needs_service_reservation
                || self.asked().iter().copied().all(ran))
    }

    pub(super) fn add(&mut self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        self.diagnostics.extend(
            diagnostics
                .into_iter()
                .map(|diag| json!(render::json(&diag))),
        );
    }

    /// The result of the run, for the frame that every run has.
    pub(super) fn settle(mut self, ctx: &Ctx<'_>) -> Outcome {
        if self.lost_stages {
            fastgate_base::trace::merge(fastgate_base::trace::TracePacket::omitted_only());
        }
        if let Some(live) = ctx.live {
            live.seen(self.seen());
            let rows = std::mem::take(&mut self.pending_timings);
            if let (false, Some((home, project)), Some(root)) =
                (rows.is_empty(), self.place.take(), self.root.clone())
            {
                live.keep_timings(History {
                    home,
                    project,
                    root,
                    rows,
                });
            }
        }
        let exit = self.exit();
        let doc = self.document(exit);
        // The JSON document holds them all.
        let said = (!ctx.json).then(|| rows(&doc, "diagnostics"));
        let said = (said.into_iter().flatten()).filter_map(|diag| diag["rendered"].as_str());
        let said: String = said.collect();
        Outcome::supervised(Printed {
            run_document: Some(doc),
            ..Printed::new(exit, String::new(), said)
        })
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
        let lost = std::mem::take(&mut self.pending_timings);
        let targets = lost.iter().flat_map(|run| &run.targets);
        self.add(
            targets.map(|row| record::omitted(&row.target, "the limit of the worker's report")),
        );
        !lost.is_empty()
    }
}
