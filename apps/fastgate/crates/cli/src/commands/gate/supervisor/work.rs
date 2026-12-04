//! Execute the rungs of a gate worker's verified selection.

use super::super::{
    capture,
    plan::{Inputs, Mode},
    report::{Report, Row, Status},
};
use super::{fault, io_fault};
use crate::commands::{
    check,
    native_check::{self, Kind, SharedClippy, pick::Pick},
    run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, EmptyPlan, Picked};
use clap::ArgMatches;
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_store::{Home, ProjectId};
use std::time::{Duration, Instant};

pub(super) struct Work<'a, 'b> {
    pub(super) ctx: &'a Ctx<'a>,
    pub(super) args: &'a ArgMatches,
    pub(super) mode: &'a Mode<'b>,
    pub(super) inputs: &'a Inputs,
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) queue: Queue,
    pub(super) lease: &'a Lease,
}

impl Work<'_, '_> {
    pub(super) fn run(
        &self,
        tests: Result<Picked, Failure>,
        binding: &str,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let picks = (!self.mode.test_only())
            .then(|| self.inputs.native_pair().ok())
            .flatten();
        let mut clippy = picks
            .as_ref()
            .and_then(|picks| SharedClippy::new(&self.inputs.loaded, picks));
        let mut tests = Some(tests);
        for index in report.requested_rungs() {
            let start = Instant::now();
            let row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                let (name, outcome) = match index {
                    0 => (
                        "lint",
                        self.native(
                            Kind::Lint,
                            picks.as_ref().map(|picks| &picks[0]),
                            clippy.as_mut(),
                        ),
                    ),
                    1 => (
                        "typecheck",
                        self.native(
                            Kind::Typecheck,
                            picks.as_ref().map(|picks| &picks[1]),
                            clippy.as_mut(),
                        ),
                    ),
                    2 => {
                        if !self.mode.test_only() {
                            self.verify_test_selection(binding)?;
                        }
                        (
                            "run",
                            self.test(
                                tests.take().expect("one test rung"),
                                &mut report.leaf_insight_memory,
                            ),
                        )
                    }
                    _ => ("check", self.check()),
                };
                Row::outcome(name, outcome, start.elapsed())
            };
            let stop = row.status.stops();
            report.rungs[index] = row;
            capture::checkpoint(report, index)?;
            if stop {
                return Ok(());
            }
        }
        Ok(())
    }

    fn verify_test_selection(&self, binding: &str) -> Result<(), Failure> {
        // Native checkers have finished. Check the original selection before test work starts.
        let current = Inputs::load(self.args, self.mode)?;
        let tests = current.tests(self.mode);
        if current.binding(tests.as_ref().ok())? != binding {
            return Err(fault("the gate plan changed before its test rung"));
        }
        Ok(())
    }

    fn check(&self) -> Result<Outcome, Failure> {
        let current = crate::selection::load(self.args)?;
        let initial = &self.inputs.loaded;
        if current.root != initial.root
            || current.project != initial.project
            || current.consulted_files != initial.consulted_files
        {
            return Err(fault("the gate config changed while the ladder ran"));
        }
        Ok(check::gate(&current, &self.inputs.repo.tracked()?))
    }

    fn native(
        &self,
        kind: Kind,
        prepared: Option<&Pick>,
        clippy: Option<&mut SharedClippy<'_>>,
    ) -> Result<Outcome, Failure> {
        let fallback;
        let pick = match prepared {
            Some(pick) => pick,
            None => {
                fallback = self.inputs.native(kind)?;
                &fallback
            }
        };
        native_check::borrowed_rung(
            self.mode.reference().unwrap_or("all"),
            &self.inputs.loaded,
            &self.inputs.repo,
            pick,
            (self.lease, self.home, self.project),
            clippy,
            || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                Ok((current.loaded, current.repo, pick))
            },
        )
    }

    fn test(
        &self,
        picked: Result<Picked, Failure>,
        memory: &mut Vec<fastgate_status::insights::MemorySample>,
    ) -> Result<Outcome, Failure> {
        let picked = picked?;
        match runview::nothing_to_run(&picked) {
            Some(EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged) => {
                Ok(Outcome::new().field("outcome", "no-work"))
            }
            Some(EmptyPlan::NoTargets) => {
                Err(fault("the changes selected no runnable test target"))
            }
            None => {
                let receipts = std::sync::Mutex::new(Vec::new());
                let ctx = Ctx {
                    insight_receipts: Some(&receipts),
                    ..self.ctx.clone()
                };
                let outcome = run::gate_tests(
                    &ctx,
                    self.args,
                    &self.inputs.loaded,
                    &picked,
                    self.home,
                    self.project,
                    self.queue.clone(),
                    self.lease,
                )?;
                *memory = receipts
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(outcome)
            }
        }
    }
}
