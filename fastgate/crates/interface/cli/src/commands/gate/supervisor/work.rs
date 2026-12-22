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
use fastgate_run::verdict_cache::Answered;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::Rung;
use std::collections::BTreeSet;
use std::ops::Range;
use std::time::{Duration, Instant};

pub(super) struct Work<'a, 'b> {
    pub(super) ctx: &'a Ctx<'a>,
    pub(super) args: &'a ArgMatches,
    pub(super) mode: &'a Mode<'b>,
    pub(super) inputs: &'a Inputs,
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) queue: &'a Queue,
    pub(super) run: &'a RunId,
    /// Without one the rungs start nothing: each is answered from stored passes, or left.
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
type NativeOutcome = (Result<Outcome, Failure>, Option<pick::ChangedConfigs>);

/// Something of a rung is left to run, and there is no grant to run it under. Holds the units that
/// were drawn for a verification sample.
pub(super) struct Left(pub(super) BTreeSet<String>);

impl Work<'_, '_> {
    fn scope(&self) -> native_check::Scoped<'_> {
        native_check::Scoped {
            run: self.run,
            lease: self.lease,
            home: self.home,
            project: self.project,
            drawn: self.drawn,
        }
    }

    /// Runs the requested rungs in order under the grant, up to one that stops the gate.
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
                self.rung(index, picks.as_ref(), clippy.as_mut(), given)
                    .map_err(|Left(_)| fault("a gate rung under a grant left units to run"))?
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

    /// The row of each of `rungs` when stored passes and the built-in check alone pass them all.
    /// The first rung that is not green ends the look, so it never reports another gate.
    pub(super) fn look(
        &self,
        tests: &Picked,
        picks: Option<&[Pick; 2]>,
        rungs: Range<usize>,
    ) -> Result<Vec<(usize, Row)>, Left> {
        let mut clippy = picks.and_then(|picks| self.shared_clippy(picks));
        let mut tests = Some(Ok(tests.clone()));
        let mut rows = Vec::new();
        for index in rungs {
            let given = (&mut tests, &mut Vec::new());
            let row = self.rung(index, picks, clippy.as_mut(), given)?;
            if !row.status.passes() {
                return Err(Left(BTreeSet::new()));
            }
            rows.push((index, row));
        }
        Ok(rows)
    }

    fn shared_clippy<'p>(&'p self, picks: &'p [Pick; 2]) -> Option<SharedClippy<'p>> {
        SharedClippy::new(&self.inputs.loaded, picks, self.scope())
    }

    fn rung(
        &self,
        index: usize,
        picks: Option<&[Pick; 2]>,
        clippy: Option<&mut SharedClippy<'_>>,
        (tests, memory): (
            &mut Option<Result<Picked, Failure>>,
            &mut Vec<fastgate_analytics::insights::MemorySample>,
        ),
    ) -> Result<Row, Left> {
        let start = Instant::now();
        // The tests time their own stages.
        let _check =
            (index != TESTS).then(|| fastgate_base::trace::target_span("check_run", RUNGS[index]));
        match index {
            0 | 1 => self.native_row(index, picks, clippy, start),
            TESTS => {
                let outcome = self.test(tests.take().expect("one test rung"), memory);
                Ok(Row::outcome("run", outcome, start.elapsed()))
            }
            _ => self.check_row(start),
        }
    }

    /// The row of the check rung, selected from the tree as this rung finds it, not as the tests
    /// found it. Without a grant nothing ran, and the look asks at its end whether the tree moved.
    fn check_row(&self, start: Instant) -> Result<Row, Left> {
        let found = match self.lease {
            Some(_) => match self.inputs.current(self.args, self.mode) {
                Ok(found) => Some(found),
                Err(failure) => return Ok(Row::outcome("check", Err(failure), start.elapsed())),
            },
            None => None,
        };
        let current = found.as_ref().unwrap_or(self.inputs);
        let row = Row::outcome("check", current.check(), start.elapsed());
        let commands = current.commands(self.mode, &[Rung::Check], None);
        let commands = self.commands_row((&current.loaded, commands.transpose()), start)?;
        Ok(match commands {
            Some(commands) => row.with_commands(commands),
            None => row,
        })
    }

    /// The row of native rung `index`, lint or typecheck, joined to its command units.
    fn native_row(
        &self,
        index: usize,
        picks: Option<&[Pick; 2]>,
        mut clippy: Option<&mut SharedClippy<'_>>,
        start: Instant,
    ) -> Result<Row, Left> {
        let (name, kind) = [("lint", Kind::Lint), ("typecheck", Kind::Typecheck)][index];
        let prepared = picks.map(|picks| &picks[index]);
        let (outcome, configs) = self.native(kind, prepared, clippy.as_deref_mut())?;
        let commands = self
            .inputs
            .commands(self.mode, kind.rungs(), configs.as_ref());
        let native = Row::outcome(name, outcome, start.elapsed());
        let commands = self.commands_row((&self.inputs.loaded, commands.transpose()), start)?;
        // Without a grant they answered from stored passes, so no process ran.
        let ran = commands.is_some() && self.lease.is_some();
        if ran {
            self.moved.set(true);
            if let Some(clippy) = clippy.as_deref() {
                clippy.ran();
            }
        }
        let lent = clippy.as_deref().filter(|clippy| clippy.lent());
        let native = match (lent, ran, picks) {
            (Some(clippy), true, Some([lint, _])) => {
                self.still_lent(name, native, clippy, lint, start)
            }
            _ => native,
        };
        Ok(match commands {
            Some(commands) => native.with_commands(commands),
            None => native,
        })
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
    ) -> Result<Option<Row>, Left> {
        let picked = match commands {
            None => return Ok(None),
            Some(Err(why)) => return Ok(Some(Row::outcome("run", Err(why), start.elapsed()))),
            Some(Ok(picked)) => picked,
        };
        let tests = run::Tests {
            args: self.args,
            loaded,
            picked: &picked,
            home: self.home,
            project: self.project,
        };
        let answered = tests.look(self.queue, self.drawn);
        let outcome = match self.lease {
            Some(lease) => tests.run(self.ctx, (self.queue, lease), (&answered, false)),
            None if tests.left(&answered).targets.is_empty() => tests.reused(self.ctx, &answered),
            None => return Err(Left(answered.sampled)),
        };
        Ok(Some(Row::outcome("run", outcome, start.elapsed())))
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
        let outcome = native_check::borrowed_rung(
            self.mode.reference().unwrap_or("all"),
            &checked,
            &self.inputs.repo,
            pick,
            self.scope(),
            clippy,
            (self.moved.get(), || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                let (checked, _) = current.chosen(&pick)?;
                Ok((checked, current.repo, pick))
            }),
        );
        let outcome = match outcome {
            Ok(RungEnd::Left(drawn)) => return Err(Left(drawn)),
            Ok(RungEnd::Done(outcome, ran)) => Ok((*outcome, ran)),
            Err(failure) => Err(failure),
        };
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
        Ok((outcome, Some(pick.changed_configs.clone())))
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
            let given = (self.answered, self.moved.get());
            let outcome = match self.lease {
                Some(lease) => tests.run(&ctx, (self.queue, lease), given)?,
                // The gate looks at its other rungs only once every test is answered.
                None => tests.reused(&ctx, self.answered)?,
            };
            *memory = receipts
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(outcome)
        })
    }
}
