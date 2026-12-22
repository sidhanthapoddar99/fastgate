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
    /// Whether a rung started a tool or a command unit, which may change a file the plan read.
    pub(super) moved: std::cell::Cell<bool>,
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
        let mut clippy = picks.as_ref().and_then(|picks| {
            let scope = (self.lease, self.home, self.project);
            SharedClippy::new(&self.inputs.loaded, picks, scope)
        });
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
                    0 | 1 => self.native_row(index, picks.as_ref(), clippy.as_mut(), start),
                    TESTS => {
                        // The plan was bound before the first rung; only a process can have moved it.
                        if !self.mode.test_only() && self.moved.get() {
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

    /// The row of native rung `index`, lint or typecheck, joined to its command units.
    fn native_row(
        &self,
        index: usize,
        picks: Option<&[Pick; 2]>,
        mut clippy: Option<&mut SharedClippy<'_>>,
        start: Instant,
    ) -> Row {
        let (name, kind) = [("lint", Kind::Lint), ("typecheck", Kind::Typecheck)][index];
        let prepared = picks.map(|picks| &picks[index]);
        let (outcome, configs) = self.native(kind, prepared, clippy.as_deref_mut());
        let commands = self
            .inputs
            .commands(self.mode, kind.rungs(), configs.as_ref());
        let native = Row::outcome(name, outcome, start.elapsed());
        let commands = self.commands_row((&self.inputs.loaded, commands.transpose()), start);
        if commands.is_some() {
            self.moved.set(true);
            if let Some(clippy) = clippy.as_deref() {
                clippy.ran();
            }
        }
        let lent = clippy.as_deref().filter(|clippy| clippy.lent());
        let native = match (lent, &commands, picks) {
            (Some(clippy), Some(_), Some([lint, _])) => {
                self.still_lent(name, native, clippy, lint, start)
            }
            _ => native,
        };
        match commands {
            Some(commands) => native.with_commands(commands),
            None => native,
        }
    }

    fn verify_test_selection(&self, binding: &str) -> Result<(), Failure> {
        // Native checkers have finished. Check the original selection before test work starts.
        if Inputs::binding_now(self.args, self.mode)? != binding {
            return Err(fault("the gate plan changed before its test rung"));
        }
        Ok(())
    }

    /// The row of the rung's command units, run by the test runner inside the gate's lease.
    fn commands_row(
        &self,
        (loaded, commands): (&Loaded, Option<Result<Picked, Failure>>),
        start: Instant,
    ) -> Option<Row> {
        let picked = commands?;
        let outcome = picked.and_then(|picked| {
            let tests = run::Tests {
                args: self.args,
                loaded,
                picked: &picked,
                home: self.home,
                project: self.project,
            };
            let answered = tests.look(&self.queue);
            tests.run(self.ctx, (&self.queue, self.lease), (&answered, false))
        });
        Some(Row::outcome("run", outcome, start.elapsed()))
    }

    /// The rung's command units, joined to `row`.
    fn with_commands(
        &self,
        row: Row,
        commands: (&Loaded, Option<Result<Picked, Failure>>),
        start: Instant,
    ) -> Row {
        match self.commands_row(commands, start) {
            Some(commands) => row.with_commands(commands),
            None => row,
        }
    }

    /// `row`, a native rung that kept a pass with the lint rung's Clippy evidence, once its command
    /// units ran: the evidence is observed again before the rung is kept, because a command unit
    /// can change a file the evidence covered. Moved or unverifiable evidence withdraws the pass.
    fn still_lent(
        &self,
        name: &str,
        row: Row,
        clippy: &SharedClippy<'_>,
        lint: &Pick,
        start: Instant,
    ) -> Row {
        let holds = Inputs::load(self.args, self.mode).is_ok_and(|current| {
            current.chosen(lint).is_ok_and(|(checked, _)| {
                let reference = self.mode.reference().unwrap_or("all");
                clippy.confirm(reference, &checked, &current.repo)
            })
        });
        if holds {
            return row;
        }
        let why = "the lint Clippy inputs that typecheck used changed while its command units ran";
        Row::outcome(name, Err(native_check::drift(why)), start.elapsed())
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
            (self.moved.get(), || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                let (checked, _) = current.chosen(&pick)?;
                Ok((checked, current.repo, pick))
            }),
        );
        // A rung that stopped may have started a tool first, and nothing says it did not.
        if outcome.as_ref().ok().is_none_or(|(_, ran)| *ran) {
            self.moved.set(true);
        }
        let outcome = outcome.map(|(outcome, _)| {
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
            let ran = self.moved.get();
            let outcome = tests.run(&ctx, (&self.queue, self.lease), (self.answered, ran))?;
            *memory = receipts
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(outcome)
        })
    }
}
