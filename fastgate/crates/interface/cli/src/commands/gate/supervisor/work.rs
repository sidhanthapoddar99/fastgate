//! Execute the rungs of a gate worker's verified selection.

use super::super::{
    capture,
    plan::{Inputs, Mode},
    report::{Report, Row, Status, TESTS},
    run_selected_tests,
};
use super::{fault, io_fault};
use crate::commands::{
    native_check::{
        self, Kind, SharedClippy,
        pick::{self, Pick},
    },
    run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::Answered;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::Rung;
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
    /// What the gate's supervisor settled before it asked the queue.
    pub(super) answered: &'a Answered,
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
            let written = fastgate_exec::process::writes::by_ended_children();
            let mut row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                // The tests time their own stages.
                let _check = (index != TESTS).then(|| {
                    fastgate_base::trace::target_span(
                        "check_run",
                        super::super::report::RUNGS[index],
                    )
                });
                match index {
                    0 | 1 => {
                        let (name, kind) =
                            [("lint", Kind::Lint), ("typecheck", Kind::Typecheck)][index];
                        let prepared = picks.as_ref().map(|picks| &picks[index]);
                        let (outcome, configs) = self.native(kind, prepared, clippy.as_mut());
                        let commands =
                            self.inputs
                                .commands(self.mode, kind.rungs(), configs.as_ref());
                        self.with_commands(
                            Row::outcome(name, outcome, start.elapsed()),
                            (&self.inputs.loaded, commands.transpose()),
                            start,
                        )
                    }
                    TESTS => {
                        if !self.mode.test_only() {
                            self.verify_test_selection(binding)?;
                        }
                        let outcome = self.test(
                            tests.take().expect("one test rung"),
                            &mut report.leaf_insight_memory,
                        );
                        Row::outcome("run", outcome, start.elapsed())
                    }
                    _ => {
                        // Selected from the tree as this rung finds it, not as the tests found it.
                        match self.inputs.current(self.args, self.mode) {
                            Ok(current) => {
                                let outcome = current.check();
                                let commands = current.commands(self.mode, &[Rung::Check], None);
                                self.with_commands(
                                    Row::outcome("check", outcome, start.elapsed()),
                                    (&current.loaded, commands.transpose()),
                                    start,
                                )
                            }
                            Err(failure) => Row::outcome("check", Err(failure), start.elapsed()),
                        }
                    }
                }
            };
            row.write_bytes = fastgate_exec::process::writes::by_ended_children()
                .zip(written)
                .and_then(|(after, before)| after.checked_sub(before));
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
        if Inputs::binding_now(self.args, self.mode)? != binding {
            return Err(fault("the gate plan changed before its test rung"));
        }
        Ok(())
    }

    /// The rung's command units, run by the test runner inside the gate's lease, joined to `row`.
    fn with_commands(
        &self,
        row: Row,
        (loaded, commands): (&Loaded, Option<Result<Picked, Failure>>),
        start: Instant,
    ) -> Row {
        let Some(picked) = commands else {
            return row;
        };
        let outcome = picked.and_then(|picked| {
            let tests = run::Tests {
                args: self.args,
                loaded,
                picked: &picked,
                home: self.home,
                project: self.project,
            };
            let answered = tests.look(&self.queue);
            tests.run(self.ctx, (&self.queue, self.lease), &answered)
        });
        row.with_commands(Row::outcome("run", outcome, start.elapsed()))
    }

    /// The rung's native outcome, and the native units whose config files its pick found changed,
    /// when it made one.
    fn native(
        &self,
        kind: Kind,
        prepared: Option<&Pick>,
        clippy: Option<&mut SharedClippy<'_>>,
    ) -> (Result<Outcome, Failure>, Option<pick::ChangedConfigs>) {
        if let Some(outcome) = pick::no_unit(kind, &self.inputs.checked) {
            return (Ok(outcome), None);
        }
        let fallback;
        let pick = match prepared {
            Some(pick) => pick,
            None => match self.inputs.native(kind) {
                Ok(pick) => {
                    fallback = pick;
                    &fallback
                }
                Err(failure) => return (Err(failure), None),
            },
        };
        let (checked, chosen) = match self.inputs.chosen(pick) {
            Ok(chosen) => chosen,
            Err(failure) => return (Err(failure), None),
        };
        let outcome = native_check::borrowed_rung(
            self.mode.reference().unwrap_or("all"),
            &checked,
            &self.inputs.repo,
            pick,
            (self.lease, self.home, self.project),
            clippy,
            || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                let (checked, _) = current.chosen(&pick)?;
                Ok((checked, current.repo, pick))
            },
        )
        .map(|outcome| {
            let outcome = outcome.diagnostics(chosen.notes);
            if chosen.checkers.is_empty() {
                outcome
            } else {
                outcome.field("checkers", chosen.checkers)
            }
        });
        (outcome, Some(pick.changed_configs.clone()))
    }

    fn test(
        &self,
        picked: Result<Picked, Failure>,
        memory: &mut Vec<fastgate_analytics::insights::MemorySample>,
    ) -> Result<Outcome, Failure> {
        let picked = picked?;
        run_selected_tests(&picked, || {
            let receipts = std::sync::Mutex::new(Vec::new());
            let ctx = Ctx {
                insight_receipts: Some(&receipts),
                ..self.ctx.clone()
            };
            let tests = run::Tests {
                args: self.args,
                loaded: &self.inputs.loaded,
                picked: &picked,
                home: self.home,
                project: self.project,
            };
            let outcome = tests.run(&ctx, (&self.queue, self.lease), self.answered)?;
            *memory = receipts
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(outcome)
        })
    }
}
