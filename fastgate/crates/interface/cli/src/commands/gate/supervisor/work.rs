//! Execute the rungs of a gate worker's verified selection.

use super::super::{
    capture,
    ground::{Ground, Mixture, Stage, Whose},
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
use fastgate_base::{RunId, started::Mark};
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::Answered;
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
    /// Whether the files are as they were when it settled that.
    pub(super) answers_hold: bool,
    /// The units beside the test targets that the gate's own look drew for a verification sample.
    pub(super) drawn: &'a BTreeSet<String>,
}

/// A native rung's outcome, and the native units whose config files its pick found changed, when it
/// made one.
pub(super) type NativeOutcome = (Result<Outcome, Failure>, Option<pick::ChangedConfigs>);

/// What the rungs of one gate hand on, from each to the next.
struct Ladder<'l, 's> {
    lease: &'l Lease,
    picks: Option<&'l [Pick; 2]>,
    clippy: Option<SharedClippy<'s>>,
    tests: Option<Result<Picked, Failure>>,
    ground: Ground,
    /// What was done since the last look at the files.
    stage: Option<Stage>,
}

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
        ground: Ground,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let picks = (!self.mode.test_only())
            .then(|| self.inputs.native_pair().ok())
            .flatten();
        let mut ladder = Ladder {
            lease,
            clippy: picks.as_ref().and_then(|picks| self.shared_clippy(picks)),
            picks: picks.as_ref(),
            tests: Some(tests),
            ground,
            stage: None,
        };
        // Only a gate that is green so far has to stand on one state of the files. Before the tests,
        // which cost the most, any gate stops on a move.
        let mut green = true;
        for index in report.requested_rungs() {
            let written = fastgate_exec::process::writes::by_ended_children();
            let mut row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                if index == TESTS {
                    self.stands(&mut ladder)?;
                }
                self.rung(&mut ladder, index, &mut report.leaf_insight_memory)?
            };
            row.write_bytes = fastgate_exec::process::writes::by_ended_children()
                .zip(written)
                .and_then(|(after, before)| after.checked_sub(before));
            let stop = row.status.stops();
            green &= row.status.passes();
            report.rungs[index] = row;
            capture::checkpoint(report, index)?;
            if stop {
                return Ok(());
            }
            // A native tool writes nothing, so the look after it can wait for what comes next.
            if green && ladder.stage != Some(Stage::Native) {
                self.stands(&mut ladder)?;
            }
        }
        Ok(())
    }

    /// Fails when a file moved since the last look, and the gate's parts do not all stand on the
    /// same files for it.
    fn stands(&self, ladder: &mut Ladder<'_, '_>) -> Result<(), Failure> {
        let Some(stage) = ladder.stage.take() else {
            return Ok(());
        };
        match self.mixture(&mut ladder.ground, stage)? {
            Some(mixture) => Err(mixture.why),
            None => Ok(()),
        }
    }

    /// What the parts of the gate in `ground` did not all read alike at the end of `stage`.
    pub(super) fn mixture(
        &self,
        ground: &mut Ground,
        stage: Stage,
    ) -> Result<Option<Mixture>, Failure> {
        let whose = Whose {
            args: self.args,
            mode: self.mode,
            inputs: self.inputs,
            unanswered: &|picked| self.unanswered(picked),
        };
        ground.mixture(stage, whose)
    }

    /// Those of `picked` that no stored pass answers for the files as they are now.
    fn unanswered(&self, picked: &Picked) -> Vec<String> {
        let tests = self.tests(self.inputs, picked);
        self.inputs.repo.offer_listing();
        let answered = tests.look(self.queue, &BTreeSet::new());
        tests.left(&answered).targets
    }

    pub(super) fn shared_clippy<'p>(&'p self, picks: &'p [Pick; 2]) -> Option<SharedClippy<'p>> {
        SharedClippy::new(&self.inputs.loaded, picks, self.scope())
    }

    fn rung(
        &self,
        ladder: &mut Ladder<'_, '_>,
        index: usize,
        memory: &mut Vec<fastgate_analytics::insights::MemorySample>,
    ) -> Result<Row, Failure> {
        let start = Instant::now();
        // The tests time their own stages.
        let _check =
            (index != TESTS).then(|| fastgate_base::trace::target_span("check_run", RUNGS[index]));
        match index {
            0 | 1 => self.native_row(ladder, index, start),
            TESTS => {
                let picked = ladder.tests.take().expect("one test rung");
                if let Ok(picked) = &picked {
                    ladder.ground.runs(picked);
                    ladder.stage = Some(Stage::Tests);
                }
                let outcome = self.test(ladder.lease, picked, memory);
                Ok(Row::outcome("run", outcome, start.elapsed()))
            }
            _ => Ok(self.check_rung(ladder, start)),
        }
    }

    /// The row of the check rung, selected from the tree as this rung finds it, which is the tree
    /// the worker selected from while no process ran since and no file moved.
    fn check_rung(&self, ladder: &mut Ladder<'_, '_>, start: Instant) -> Row {
        ladder.stage = Some(Stage::Check);
        if self.inputs.mark.quiet() && ladder.ground.still() {
            return self.check_row(ladder, self.inputs, start);
        }
        match self.inputs.current(self.args, self.mode) {
            Ok(current) => self.check_row(ladder, &current, start),
            Err(failure) => Row::outcome("check", Err(failure), start.elapsed()),
        }
    }

    /// The row of the check rung, with its command units, selected from `inputs`.
    fn check_row(&self, ladder: &mut Ladder<'_, '_>, inputs: &Inputs, start: Instant) -> Row {
        let row = Row::outcome("check", inputs.check(), start.elapsed());
        let commands = inputs.commands(self.mode, &[Rung::Check], None);
        match commands.transpose() {
            Some(picked) => row.with_commands(self.commands_row(ladder, (inputs, picked), start)),
            None => row,
        }
    }

    /// The row of native rung `index`, lint or typecheck, joined to its command units.
    fn native_row(
        &self,
        ladder: &mut Ladder<'_, '_>,
        index: usize,
        start: Instant,
    ) -> Result<Row, Failure> {
        let (name, kind) = NATIVE[index];
        let prepared = ladder.picks.map(|picks| &picks[index]);
        let given = (ladder.clippy.as_mut(), &mut ladder.ground);
        let (outcome, configs) = self
            .native(kind, prepared, given)
            .map_err(|_| fault("a gate rung under a grant left units to run"))?;
        ladder.stage = Some(Stage::Native);
        let commands = self
            .inputs
            .commands(self.mode, kind.rungs(), configs.as_ref());
        let native = Row::outcome(name, outcome, start.elapsed());
        let commands = match commands.transpose() {
            Some(picked) => {
                // From here on the project's own programs write files too.
                if native.status.passes() {
                    self.stands(ladder)?;
                }
                ladder.stage = Some(Stage::Commands(name));
                Some(self.commands_row(ladder, (self.inputs, picked), start))
            }
            None => None,
        };
        let native = match (&ladder.clippy, ladder.picks) {
            (Some(clippy), Some([lint, _])) if clippy.lent() && native.status.passes() => {
                self.still_lent(name, native, clippy, lint, start)
            }
            _ => native,
        };
        Ok(match commands {
            Some(commands) => native.with_commands(commands),
            None => native,
        })
    }

    /// The row of a rung's command units, run by the test runner inside the gate's lease.
    fn commands_row(
        &self,
        ladder: &mut Ladder<'_, '_>,
        (inputs, picked): (&Inputs, Result<Picked, Failure>),
        start: Instant,
    ) -> Row {
        inputs.repo.offer_listing();
        let outcome = picked.and_then(|picked| {
            ladder.ground.runs(&picked);
            let tests = run::Tests {
                borrows: false,
                ..self.tests(inputs, &picked)
            };
            let looked = Mark::now();
            let answered = tests.look(self.queue, self.drawn);
            tests.run(self.ctx, (self.queue, ladder.lease), (&answered, looked))
        });
        Row::outcome("run", outcome, start.elapsed())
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

    /// `row`, a native rung that kept a pass with the lint rung's Clippy evidence: the evidence is
    /// looked at again at the end of the rung, for the files that Git does not list. Moved or
    /// unverifiable evidence withdraws the pass.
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
            let (checked, _) = self.inputs.chosen(lint).map_err(unread)?;
            clippy.confirm(&checked, &self.inputs.repo)
        };
        let Err(what) = stands() else {
            return row;
        };
        let why = format!(
            "the lint Clippy inputs that typecheck used changed before the {name} rung ended: {what}"
        );
        Row::outcome(name, Err(native_check::drift(why)), start.elapsed())
    }

    /// The rung's native outcome, and the native units whose config files its pick found changed,
    /// when it made one.
    pub(super) fn native(
        &self,
        kind: Kind,
        prepared: Option<&Pick>,
        (clippy, ground): (Option<&mut SharedClippy<'_>>, &mut Ground),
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
        self.inputs.repo.offer_listing();
        let outcome = native_check::borrowed_rung(
            self.mode.reference().unwrap_or("all"),
            &checked,
            &self.inputs.repo,
            pick,
            self.scope(),
            clippy,
        );
        let outcome = match outcome {
            Ok(RungEnd::Left(drawn)) => {
                return Err(Left {
                    drawn,
                    ..Left::default()
                });
            }
            Ok(RungEnd::Done(done)) => {
                let (outcome, rests_on) = *done;
                ground.stands_on((&checked, &self.inputs.repo), rests_on);
                Ok(outcome)
            }
            Err(failure) => Err(failure),
        };
        let outcome = outcome.map(|outcome| {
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
            let looked = Mark::now();
            let again =
                (!self.answers_hold).then(|| tests.look(self.queue, &self.answered.sampled));
            let given = match &again {
                Some(answered) => (answered, looked),
                None => (self.answered, self.inputs.mark),
            };
            let outcome = tests.run(&ctx, (self.queue, lease), given)?;
            *memory = receipts
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(outcome)
        })
    }
}
