//! Execute the rows of a gate worker's verified lane.

use super::super::{
    Lane, Samples, capture, check_hook,
    plan::{Inputs, Mode},
    report::{Report, Row, Status},
    reuse_switch::Reuse,
};
use super::{fault, io_fault};
use crate::commands::{
    check,
    land::presubmit,
    native_check::{self, EditClippy, Kind, pick::Pick},
    run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, EmptyPlan, Picked};
use clap::ArgMatches;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, Queue, launch::Interrupt};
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
    pub(super) reuse: Reuse,
    pub(super) samples: Option<&'a Samples>,
}

impl Work<'_, '_> {
    pub(super) fn run_lane(
        &self,
        lane: Lane,
        tests: Result<Picked, Failure>,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let bypass = self.reuse.bypass();
        let picks = (lane == Lane::Edit)
            .then(|| self.inputs.native_pair().ok())
            .flatten();
        let mut clippy = picks.as_ref().and_then(|picks| {
            EditClippy::new(&self.inputs.loaded, picks, |name| {
                self.samples.is_none_or(|samples| {
                    samples
                        .native_tree
                        .get(name)
                        .is_none_or(|draw| !draw.selected)
                        || samples.native_shared_clippy.contains(name)
                })
            })
        });
        let mut tests = Some(tests);
        for index in lane.rungs() {
            let start = Instant::now();
            let row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                let (name, outcome) = match index {
                    0 => (
                        "lint",
                        self.native(
                            Kind::Lint,
                            bypass,
                            picks.as_ref().map(|picks| &picks[0]),
                            clippy.as_mut(),
                        ),
                    ),
                    1 => (
                        "typecheck",
                        self.native(
                            Kind::Typecheck,
                            bypass,
                            picks.as_ref().map(|picks| &picks[1]),
                            clippy.as_mut(),
                        ),
                    ),
                    2 => (
                        "run",
                        self.test(
                            tests.take().expect("one test rung"),
                            bypass,
                            &mut report.leaf_insight_memory,
                        ),
                    ),
                    _ => ("check", self.check()),
                };
                Row::outcome(name, outcome, start.elapsed())
            };
            let stop = row.status.stops();
            report.rungs[index] = row;
            report.segment_maintenance |= fastgate_passes::segment_maintenance_requested();
            capture::checkpoint(report, index)?;
            if stop {
                return Ok(());
            }
        }
        Ok(())
    }

    fn check(&self) -> Result<Outcome, Failure> {
        let mut current = crate::selection::load(self.args)?;
        presubmit::apply(&mut current)?;
        let initial = &self.inputs.loaded;
        if current.root != initial.root
            || current.project != initial.project
            || current.consulted_files != initial.consulted_files
            || presubmit::policies(&current) != presubmit::policies(initial)
            || presubmit::command_policies(&current) != presubmit::command_policies(initial)
        {
            return Err(fault("the gate config changed while the ladder ran"));
        }
        let outcome = check::gate(&current, &self.inputs.repo.tracked()?);
        if outcome.exit_code(true) != 0 {
            return Ok(outcome);
        }
        check_hook::run(
            outcome,
            &current,
            self.lease,
            self.mode,
            self.inputs.base(),
            &self.queue.store.output_path(self.lease.run()),
        )
    }

    fn native(
        &self,
        kind: Kind,
        bypass: Option<&'static str>,
        prepared: Option<&Pick>,
        clippy: Option<&mut EditClippy<'_>>,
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
            bypass,
            self.samples.map(|samples| &samples.native_tree),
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
        bypass: Option<&'static str>,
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
                    bypass,
                    self.samples,
                )?;
                *memory = receipts
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(outcome)
            }
        }
    }
}
