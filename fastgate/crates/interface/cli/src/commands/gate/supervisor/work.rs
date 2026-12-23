//! Execute the rungs of a gate worker's verified selection.

use super::super::{
    capture,
    plan::{Inputs, Mode},
    report::{RUNGS, Report, Row, Status, TESTS},
    run_selected_tests,
};
use super::{fault, io_fault};
use crate::commands::{
    native_check::{
        self, Kind, RungEnd, SharedClippy,
        pick::{self, Pick},
    },
    run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::{Answered, toolset};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::select::Rung;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The rungs that native checks run on, in the gate's order.
pub(super) const NATIVE: [(&str, Kind); 2] = [("lint", Kind::Lint), ("typecheck", Kind::Typecheck)];

pub(super) struct Work<'a, 'b> {
    pub(super) ctx: &'a Ctx<'a>,
    pub(super) args: &'a ArgMatches,
    pub(super) mode: &'a Mode<'b>,
    pub(super) inputs: &'a Inputs,
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) queue: &'a Queue,
    pub(super) run: &'a RunId,
    /// Without one no tool starts: a native check is answered from stored passes, or left.
    pub(super) lease: Option<&'a Lease>,
    /// What the gate's supervisor settled before it asked the queue.
    pub(super) answered: &'a Answered,
    /// The units beside the test targets that the gate's own look drew for a verification sample.
    pub(super) drawn: &'a BTreeSet<String>,
    /// Whether a rung started a tool or a command unit, which may change a file the plan read.
    pub(super) moved: std::cell::Cell<bool>,
}

/// A native rung's outcome, and the native units whose config files its pick found changed, when it
/// made one.
pub(super) type NativeOutcome = (Result<Outcome, Failure>, Option<pick::ChangedConfigs>);

/// Something of a rung is left to run, and there is no grant to run it under.
#[derive(Default)]
pub(super) struct Left {
    /// The units that were drawn for a verification sample.
    pub(super) drawn: BTreeSet<String>,
    /// The command units that have to run, and what answers for the others of their rung.
    pub(super) commands: Option<Box<(Vec<String>, Answered)>>,
}

impl Work<'_, '_> {
    fn scope(&self) -> native_check::Scoped<'_> {
        native_check::Scoped {
            run: self.run,
            command: self.run,
            lease: self.lease,
            home: self.home,
            project: self.project,
            drawn: self.drawn,
        }
    }

    /// Runs the requested rungs in order under the grant, up to one that stops the gate.
    pub(super) fn run(
        &self,
        lease: &Lease,
        tests: Result<Picked, Failure>,
        binding: &str,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let picks = (!self.mode.test_only())
            .then(|| self.inputs.native_pair().ok())
            .flatten();
        let mut clippy = picks.as_ref().and_then(|picks| self.shared_clippy(picks));
        let mut tests = Some(tests);
        for index in report.requested_rungs() {
            let written = fastgate_exec::process::writes::by_ended_children();
            let mut row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                // The plan was bound before the first rung; only a process can have moved it.
                if index == TESTS && !self.mode.test_only() && self.moved.get() {
                    self.verify_test_selection(binding)?;
                }
                let given = (&mut tests, &mut report.leaf_insight_memory);
                self.rung(lease, index, picks.as_ref(), clippy.as_mut(), given)?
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

    pub(super) fn shared_clippy<'p>(&'p self, picks: &'p [Pick; 2]) -> Option<SharedClippy<'p>> {
        SharedClippy::new(&self.inputs.loaded, picks, self.scope())
    }

    fn rung(
        &self,
        lease: &Lease,
        index: usize,
        picks: Option<&[Pick; 2]>,
        clippy: Option<&mut SharedClippy<'_>>,
        (tests, memory): (
            &mut Option<Result<Picked, Failure>>,
            &mut Vec<fastgate_analytics::insights::MemorySample>,
        ),
    ) -> Result<Row, Failure> {
        let start = Instant::now();
        // The tests time their own stages.
        let _check =
            (index != TESTS).then(|| fastgate_base::trace::target_span("check_run", RUNGS[index]));
        match index {
            0 | 1 => self.native_row(lease, index, picks, clippy, start),
            TESTS => {
                let outcome = self.test(lease, tests.take().expect("one test rung"), memory);
                Ok(Row::outcome("run", outcome, start.elapsed()))
            }
            _ => Ok(self.check_rung(lease, start)),
        }
    }

    /// The row of the check rung, selected from the tree as this rung finds it, which is the tree
    /// the worker selected from while no process ran since.
    fn check_rung(&self, lease: &Lease, start: Instant) -> Row {
        if !self.moved.get() {
            return self.check_row(lease, self.inputs, start);
        }
        match self.inputs.current(self.args, self.mode) {
            Ok(current) => self.check_row(lease, &current, start),
            Err(failure) => Row::outcome("check", Err(failure), start.elapsed()),
        }
    }

    /// The row of the check rung, with its command units, selected from `inputs`.
    fn check_row(&self, lease: &Lease, inputs: &Inputs, start: Instant) -> Row {
        let row = Row::outcome("check", inputs.check(), start.elapsed());
        let commands = inputs.commands(self.mode, &[Rung::Check], None);
        match self.commands_row(lease, (inputs, commands.transpose()), start) {
            Some((commands, _)) => row.with_commands(commands),
            None => row,
        }
    }

    /// Lets the next look start from what the look before it read, while no process ran.
    pub(super) fn offer_look(&self) {
        if !self.moved.get() {
            self.inputs.repo.offer_listing();
        }
    }

    /// Notes that a process ran which may have changed a file, a tool or its settings, so nothing
    /// that was read before it is used again.
    fn process_ran(&self) {
        self.moved.set(true);
        toolset::forget();
    }

    /// The row of native rung `index`, lint or typecheck, joined to its command units.
    fn native_row(
        &self,
        lease: &Lease,
        index: usize,
        picks: Option<&[Pick; 2]>,
        mut clippy: Option<&mut SharedClippy<'_>>,
        start: Instant,
    ) -> Result<Row, Failure> {
        let (name, kind) = NATIVE[index];
        let prepared = picks.map(|picks| &picks[index]);
        let (outcome, configs) = self
            .native(kind, prepared, clippy.as_deref_mut())
            .map_err(|_| fault("a gate rung under a grant left units to run"))?;
        let commands = self
            .inputs
            .commands(self.mode, kind.rungs(), configs.as_ref());
        let native = Row::outcome(name, outcome, start.elapsed());
        let commands = (self.inputs, commands.transpose());
        let commands = self.commands_row(lease, commands, start);
        let ran = commands.as_ref().is_some_and(|(_, ran)| *ran);
        if ran && let Some(clippy) = clippy.as_deref() {
            clippy.ran();
        }
        let lent = clippy.as_deref().filter(|clippy| clippy.lent());
        let native = match (lent, ran, picks) {
            (Some(clippy), true, Some([lint, _])) => {
                self.still_lent(name, native, clippy, lint, start)
            }
            _ => native,
        };
        Ok(match commands {
            Some((commands, _)) => native.with_commands(commands),
            None => native,
        })
    }

    fn verify_test_selection(&self, binding: &str) -> Result<(), Failure> {
        // Native checkers have finished. Check the original selection before test work starts.
        if self.inputs.binding_now(self.args, self.mode)? != binding {
            return Err(fault("the gate plan changed before its test rung"));
        }
        Ok(())
    }

    /// The row of the rung's command units, run by the test runner inside the gate's lease, and
    /// whether one of them ran instead of answering from its stored pass.
    fn commands_row(
        &self,
        lease: &Lease,
        (inputs, commands): (&Inputs, Option<Result<Picked, Failure>>),
        start: Instant,
    ) -> Option<(Row, bool)> {
        let picked = commands?;
        self.offer_look();
        let mut ran = false;
        let outcome = picked.and_then(|picked| {
            let tests = run::Tests {
                borrows: false,
                ..self.tests(inputs, &picked)
            };
            let answered = tests.look(self.queue, self.drawn);
            ran = !tests.left(&answered).targets.is_empty();
            let outcome = tests.run(self.ctx, (self.queue, lease), (&answered, false));
            if ran {
                self.process_ran();
            }
            outcome
        });
        Some((Row::outcome("run", outcome, start.elapsed()), ran))
    }

    /// The run of `picked`, test targets or the command units of a rung, selected from `inputs`.
    pub(super) fn tests<'t>(&'t self, inputs: &'t Inputs, picked: &'t Picked) -> run::Tests<'t> {
        run::Tests {
            args: self.args,
            loaded: &inputs.loaded,
            picked,
            home: self.home,
            project: self.project,
            whole: !self.mode.test_only(),
            commit: inputs.head().ok().flatten(),
            borrows: true,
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
        let stands = || {
            let unread = |_| "they could not be read again".to_owned();
            let current = self.inputs.again(self.args, self.mode).map_err(unread)?;
            let (checked, _) = current.chosen(lint).map_err(unread)?;
            let reference = self.mode.reference().unwrap_or("all");
            clippy.confirm(reference, &checked, &current.repo)
        };
        let Err(what) = stands() else {
            return row;
        };
        let why = format!(
            "the lint Clippy inputs that typecheck used changed while its command units ran: {what}"
        );
        Row::outcome(name, Err(native_check::drift(why)), start.elapsed())
    }

    /// The rung's native outcome, and the native units whose config files its pick found changed,
    /// when it made one.
    pub(super) fn native(
        &self,
        kind: Kind,
        prepared: Option<&Pick>,
        clippy: Option<&mut SharedClippy<'_>>,
    ) -> Result<NativeOutcome, Left> {
        if let Some(outcome) = pick::no_unit(kind, &self.inputs.checked) {
            return Ok((Ok(outcome), None));
        }
        let fallback;
        let pick = match prepared {
            Some(pick) => pick,
            None => match self.inputs.native(kind) {
                Ok(pick) => {
                    fallback = pick;
                    &fallback
                }
                Err(failure) => return Ok((Err(failure), None)),
            },
        };
        let (checked, chosen) = match self.inputs.chosen(pick) {
            Ok(chosen) => chosen,
            Err(failure) => return Ok((Err(failure), None)),
        };
        self.offer_look();
        let outcome = native_check::borrowed_rung(
            self.mode.reference().unwrap_or("all"),
            &checked,
            &self.inputs.repo,
            pick,
            self.scope(),
            clippy,
            (self.moved.get(), || {
                let current = self.inputs.again(self.args, self.mode)?;
                let pick = current.native(kind)?;
                let (checked, _) = current.chosen(&pick)?;
                Ok((checked, current.repo, pick))
            }),
        );
        let outcome = match outcome {
            Ok(RungEnd::Left(drawn)) => {
                return Err(Left {
                    drawn,
                    ..Left::default()
                });
            }
            Ok(RungEnd::Done(outcome, ran)) => Ok((*outcome, ran)),
            Err(failure) => Err(failure),
        };
        // A rung that stopped may have started a tool first, and nothing says it did not.
        if outcome.as_ref().ok().is_none_or(|(_, ran)| *ran) {
            self.process_ran();
        }
        let outcome = outcome.map(|(outcome, _)| {
            let outcome = outcome.diagnostics(chosen.notes);
            if chosen.checkers.is_empty() {
                outcome
            } else {
                outcome.field("checkers", chosen.checkers)
            }
        });
        Ok((outcome, Some(pick.changed_configs.clone())))
    }

    fn test(
        &self,
        lease: &Lease,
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
            let tests = self.tests(self.inputs, &picked);
            let given = (self.answered, self.moved.get());
            let outcome = tests.run(&ctx, (self.queue, lease), given);
            if !tests.left(self.answered).targets.is_empty() {
                self.process_ran();
            }
            let outcome = outcome?;
            *memory = receipts
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(outcome)
        })
    }
}
