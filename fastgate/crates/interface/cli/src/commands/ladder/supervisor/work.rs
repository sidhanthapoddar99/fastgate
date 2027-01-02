//! Execute the rungs of a gate worker's verified selection.

use super::super::{
    capture,
    ground::{Ground, Mixture, Stage, Whose},
    plan::Inputs,
    report::{Report, Row, Status},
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
use crate::frame::events::worker::{Relay, Tells};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use crate::selection::{
    asked::Asked,
    older::{self, Older},
    step::Step,
};
use clap::ArgMatches;
use fastgate_base::{RunId, started::Mark, sync::lock};
use fastgate_exec::process::writes::Totals;
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::{Answered, Waited};
use fastgate_store::{Home, ProjectId};
use std::cell::{LazyCell, RefCell};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) struct Work<'a> {
    pub(super) ctx: &'a Ctx<'a>,
    /// The way to the gate's view, when somebody reads it.
    pub(super) relay: Option<&'a Relay>,
    pub(super) args: &'a ArgMatches,
    pub(super) asked: &'a Asked,
    pub(super) inputs: &'a Inputs,
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) queue: &'a Queue,
    pub(super) run: &'a RunId,
    /// This command, of which the lease of `run` can hold several.
    pub(super) command: &'a RunId,
    /// Without one no tool starts: a native check is answered from stored passes, or left.
    pub(super) lease: Option<&'a Lease>,
    /// What the gate's supervisor settled before it asked the queue.
    pub(super) answered: &'a Answered,
    /// Whether the files are as they were when it settled that.
    pub(super) answers_hold: bool,
    /// The units beside the test targets that the gate's own look drew for a verification sample.
    pub(super) drawn: &'a BTreeSet<String>,
    /// What the gate waited for in vain, and does not wait for again before a target ran.
    pub(super) waited: &'a RefCell<Waited>,
}

/// What the pick of a native rung found of its units.
pub(super) struct Reached {
    /// Those whose config files changed.
    configs: pick::ChangedConfigs,
    /// Those that no change leads to.
    older: Older,
}

/// A native rung's outcome, and what its pick found, when it made one.
pub(super) type NativeOutcome = (Result<Outcome, Failure>, Option<Reached>);

/// What the rungs of one gate hand on, from each to the next.
struct Ladder<'l, 's> {
    lease: &'l Lease,
    picks: Option<&'l [Pick; 2]>,
    clippy: Option<SharedClippy<'s>>,
    tests: Option<Result<Picked, Failure>>,
    ground: Ground,
    /// What was done since the last look at the files.
    stage: Option<Stage>,
    confirmed: Option<(Mark, Answered)>,
}

impl Ladder<'_, '_> {
    /// A pass confirmed before another command ran cannot answer after it.
    fn covers(&self, picked: &Picked, fresh: impl Fn(&str) -> bool) -> bool {
        let Some((mark, answers)) = &self.confirmed else {
            return false;
        };
        self.ground.still()
            && mark.quiet()
            && picked
                .targets
                .iter()
                .all(|name| answers.passes.contains_key(name) || fresh(name))
    }

    fn take_confirmed(
        &mut self,
        picked: &Picked,
        loaded: &fastgate_workspace::config::Loaded,
    ) -> Option<Answered> {
        if !self.covers(picked, |name| {
            fastgate_run::verdict_cache::always_runs(loaded, name)
        }) {
            return None;
        }
        let (_, confirmed) = self.confirmed.as_mut()?;
        let mut own = Answered {
            at: confirmed.at,
            ..Answered::default()
        };
        for name in &picked.targets {
            if let Some(pass) = confirmed.passes.remove(name) {
                own.passes.insert(name.clone(), pass);
            }
            if let Some(files) = confirmed.glob_reads.remove(name) {
                own.glob_reads.insert(name.clone(), files);
            }
        }
        Some(own)
    }
}

/// Something of a rung is left to run, and there is no grant to run it under.
#[derive(Default)]
pub(super) struct Left {
    /// The units that were drawn for a verification sample.
    pub(super) drawn: BTreeSet<String>,
    /// The command units that have to run, and what answers for the others of their rung.
    pub(super) commands: Option<Box<(Vec<String>, Answered)>>,
}

impl Work<'_> {
    pub(super) fn scope(&self) -> native_check::Scoped<'_> {
        // Only the run that the grant was made for may ask for more of it.
        let own = self.lease.is_some() && self.run == self.command;
        native_check::Scoped {
            run: self.run,
            command: self.command,
            lease: self.lease,
            limits: own.then_some(self.queue.limits),
            home: self.home,
            project: self.project,
            drawn: self.drawn,
            tells: None,
        }
    }

    /// The view's part for the units of `rung`, or without one for the test targets.
    fn tells(&self, rung: Option<&'static str>) -> Option<Tells<'_>> {
        self.relay.map(|relay| relay.on(rung))
    }

    /// Runs the requested rungs in order under the grant, up to one that stops the gate.
    pub(super) fn run(
        &self,
        lease: &Lease,
        tests: Result<Picked, Failure>,
        mut ground: Ground,
        commands: Option<&Answered>,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let picks = self.native_pair();
        self.plan_ahead(&mut ground, &tests);
        let confirmed = commands.and_then(|passes| self.confirm(passes, &mut ground));
        let mut ladder = Ladder {
            lease,
            clippy: picks.as_ref().and_then(|picks| self.shared_clippy(picks)),
            picks: picks.as_ref(),
            tests: Some(tests),
            ground,
            stage: None,
            confirmed,
        };
        // Only a gate that is green so far has to stand on one state of the files. Before the tests,
        // which cost the most, any gate stops on a move.
        let mut green = true;
        let steps = report.asked().to_vec();
        // Only a run's owner can attribute its whole slice or Job to this command.
        let held = LazyCell::new(|| lease.enclosing_unit_handle().ok().flatten());
        for (at, step) in steps.iter().copied().enumerate() {
            let own = step != Step::Test && self.run == self.command;
            let read = || Totals::read(|| if own { held.as_ref() } else { None });
            let before = read();
            let mut row = if interrupt.requested() {
                let (status, none) = (Status::Interrupted, Duration::ZERO);
                Row::new(step, status, none, None)
            } else {
                if step == Step::Test {
                    self.before_tests(&mut ladder)?;
                }
                match self.rung(&mut ladder, step, &mut report.leaf_insight_memory)? {
                    Some(row) => row,
                    None => {
                        report.needs_service_reservation = true;
                        return Ok(());
                    }
                }
            };
            let used = read().since(before);
            row.write_bytes = used.bytes;
            if step != Step::Test && matches!(row.status, Status::Passed | Status::Failed) {
                row.cpu_ms = used.cpu.map(fastgate_base::time::millis);
            }
            let stop = row.status.stops(report.goes_on);
            green &= row.status.passes();
            report.rungs.tell(row);
            if self.ctx.run_worker.is_some() {
                capture::checkpoint(report, step)?;
            }
            if stop {
                return Ok(());
            }
            // One look covers both native rungs, so it waits for what comes next, if anything does.
            let last = at + 1 == steps.len();
            if green && (last || ladder.stage != Some(Stage::Native)) {
                self.stands(&mut ladder)?;
            }
        }
        Ok(())
    }

    /// The test rung may consist entirely of answers the gate already has. In that
    /// case the look immediately after it covers the preceding read-only rungs too.
    /// Keep the stricter, pre-test rules on edits and changes to the index.
    fn before_tests(&self, ladder: &mut Ladder<'_, '_>) -> Result<(), Failure> {
        let reused = |picked: &Picked| {
            picked
                .targets
                .iter()
                .all(|name| self.answered.passes.contains_key(name))
        };
        if ladder.stage == Some(Stage::Native)
            && self.answers_hold
            && self.inputs.mark.quiet()
            && ladder
                .tests
                .as_ref()
                .and_then(|t| t.as_ref().ok())
                .is_some_and(reused)
        {
            ladder.stage = Some(Stage::Passes);
            return Ok(());
        }
        self.stands(ladder)
    }

    /// One post-admission look covers the commands up to the first possible writer.
    fn confirm(&self, passes: &Answered, ground: &mut Ground) -> Option<(Mark, Answered)> {
        if !self.answers_hold || !self.inputs.mark.quiet() {
            return None;
        }
        let mark = Mark::now();
        ground.watch(&self.inputs.loaded, &self.inputs.repo, passes);
        self.inputs.repo.offer_listing();
        let names: Vec<_> = passes.passes.keys().cloned().collect();
        let picked = crate::runview::named(&self.inputs.loaded, &names).ok()?;
        let tests = self.tests(self.inputs, &picked);
        tests
            .confirm_commands(self.queue, passes)
            .then(|| (mark, passes.clone()))
    }

    /// Tells `ground` what runs after the first rung. Only a project with recipes needs to know,
    /// whose files change while the parts that read them still wait.
    fn plan_ahead(&self, ground: &mut Ground, tests: &Result<Picked, Failure>) {
        if self.inputs.loaded.config.recipes.blocks.is_empty() {
            return;
        }
        let commands = [Step::Lint, Step::Typecheck]
            .into_iter()
            .filter_map(|step| {
                let picked = self.inputs.commands(self.asked, step, None);
                picked.ok().flatten()
            });
        for picked in commands.chain(tests.as_ref().ok().cloned()) {
            ground.will_run(&picked);
        }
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
            asked: self.asked,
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

    pub(super) fn shared_clippy<'p>(
        &'p self,
        [lint, _]: &'p [Pick; 2],
    ) -> Option<SharedClippy<'p>> {
        SharedClippy::new(&self.inputs.loaded, lint, self.scope())
    }

    fn rung(
        &self,
        ladder: &mut Ladder<'_, '_>,
        step: Step,
        memory: &mut Vec<fastgate_analytics::insights::MemorySample>,
    ) -> Result<Option<Row>, Failure> {
        let start = Instant::now();
        // The tests time their own stages.
        let _check = (step != Step::Test)
            .then(|| fastgate_base::trace::target_span("check_run", step.name()));
        if let Some(kind) = Kind::of_step(step) {
            return self.native_row(ladder, (step, kind), start);
        }
        match step {
            Step::Test => {
                let picked = ladder.tests.take().expect("one test rung");
                let older = older_of(&picked);
                // No test ran between the pre-test look and this empty rung.
                if let Ok(picked) = &picked
                    && !picked.targets.is_empty()
                {
                    ladder.ground.runs(picked);
                    ladder.stage.get_or_insert(Stage::Tests);
                }
                let outcome = match self.test(ladder.lease, picked, &mut ladder.ground, memory) {
                    Ok(run::GateRun::Done(outcome)) => Ok(*outcome),
                    Ok(run::GateRun::ReserveServices) => return Ok(None),
                    Err(failure) => Err(failure),
                };
                let row = Row::outcome(step, outcome, start.elapsed());
                Ok(Some(row.telling(&older)))
            }
            _ => self.check_rung(ladder, start),
        }
    }

    /// The row of the check rung, selected from the tree as this rung finds it, which is the tree
    /// the worker selected from while no process ran since and no file moved.
    fn check_rung(
        &self,
        ladder: &mut Ladder<'_, '_>,
        start: Instant,
    ) -> Result<Option<Row>, Failure> {
        ladder.stage = Some(Stage::Check);
        if self.inputs.mark.quiet() && ladder.ground.still() {
            return self.check_row(ladder, self.inputs, start);
        }
        match self.inputs.current(self.args, self.asked) {
            Ok(current) => self.check_row(ladder, &current, start),
            Err(failure) => Ok(Some(Row::outcome(
                Step::Check,
                Err(failure),
                start.elapsed(),
            ))),
        }
    }

    /// The row of the check rung, with its command units, selected from `inputs`.
    fn check_row(
        &self,
        ladder: &mut Ladder<'_, '_>,
        inputs: &Inputs,
        start: Instant,
    ) -> Result<Option<Row>, Failure> {
        let row = Row::outcome(Step::Check, self.own_check(inputs), start.elapsed());
        let commands = inputs.commands(self.asked, Step::Check, None);
        match commands.transpose() {
            Some(picked) => match self.commands_row(ladder, Step::Check, (inputs, picked), start) {
                Some(cmd_row) => Ok(Some(row.with_commands(cmd_row))),
                None => Ok(None),
            },
            None => Ok(Some(row)),
        }
    }

    /// fastgate's own checks of the tree, in a run that takes the whole kind.
    pub(super) fn own_check(&self, inputs: &Inputs) -> Result<Outcome, Failure> {
        match self.asked.whole(Step::Check) {
            true => inputs.check(),
            false => Ok(pick::no_work()),
        }
    }

    /// The picks of both native kinds together, for a run that takes each whole.
    pub(super) fn native_pair(&self) -> Option<[Pick; 2]> {
        self.inputs.native_pair(self.asked)
    }

    /// The row of `step`, the native rung of `kind`, joined to its command units.
    fn native_row(
        &self,
        ladder: &mut Ladder<'_, '_>,
        (step, kind): (Step, Kind),
        start: Instant,
    ) -> Result<Option<Row>, Failure> {
        let prepared = ladder.picks.map(|picks| kind.of(picks));
        let given = (ladder.clippy.as_mut(), &mut ladder.ground);
        let (outcome, reached) = self
            .native(kind, prepared, given)
            .map_err(|_| fault("a step under a grant left checks to run"))?;
        let _ = ladder.lease.end_loans(self.queue);
        ladder.stage = Some(Stage::Native);
        let configs = reached.as_ref().map(|reached| &reached.configs);
        let commands = self.inputs.commands(self.asked, step, configs);
        let native = Row::outcome(step, outcome, start.elapsed());
        let native = match &reached {
            Some(reached) => native.telling(&reached.older),
            None => native,
        };
        let commands = match commands.transpose() {
            Some(picked) => {
                // A confirmed rung starts nothing. Its final file check can cover the
                // preceding native work too, up to the next possible writer.
                let quiet = picked.as_ref().is_ok_and(|p| ladder.covers(p, |_| false));
                if !quiet {
                    if native.status.passes() {
                        self.stands(ladder)?;
                    }
                    ladder.stage = Some(Stage::Commands(step));
                }
                match self.commands_row(ladder, step, (self.inputs, picked), start) {
                    Some(cmd_row) => Some(cmd_row),
                    None => return Ok(None),
                }
            }
            None => None,
        };
        let native = match (&ladder.clippy, ladder.picks) {
            (Some(clippy), Some([lint, _])) if clippy.lent() && native.status.passes() => {
                self.still_lent(native, clippy, lint, start)
            }
            _ => native,
        };
        Ok(Some(match commands {
            Some(commands) => native.with_commands(commands),
            None => native,
        }))
    }

    /// The row of the command units of `step`, run by the test runner inside the gate's lease.
    fn commands_row(
        &self,
        ladder: &mut Ladder<'_, '_>,
        step: Step,
        (inputs, picked): (&Inputs, Result<Picked, Failure>),
        start: Instant,
    ) -> Option<Row> {
        inputs.repo.offer_listing();
        let older = older_of(&picked);
        let outcome = match picked.and_then(|picked| {
            ladder.ground.runs(&picked);
            let tests = run::Tests {
                borrows: false,
                tells: self.tells(Some(step.name())),
                ..self.tests(inputs, &picked)
            };
            let looked = Mark::now();
            let answered = ladder
                .take_confirmed(&picked, &inputs.loaded)
                .unwrap_or_else(|| tests.look(self.queue, self.drawn));
            ladder
                .ground
                .remember(&inputs.loaded, &inputs.repo, &answered);
            tests.run(self.ctx, (self.queue, ladder.lease), (&answered, looked))
        }) {
            Ok(run::GateRun::Done(outcome)) => Ok(*outcome),
            Ok(run::GateRun::ReserveServices) => return None,
            Err(failure) => Err(failure),
        };
        Some(Row::commands(step, outcome, start.elapsed()).telling(&older))
    }

    /// The run of `picked`, test targets or the command units of a rung, selected from `inputs`.
    pub(super) fn tests<'t>(&'t self, inputs: &'t Inputs, picked: &'t Picked) -> run::Tests<'t> {
        run::Tests {
            args: self.args,
            loaded: &inputs.loaded,
            picked,
            home: self.home,
            project: self.project,
            whole: self.asked.takes_day_old(),
            commit: inputs.head().ok().flatten(),
            borrows: true,
            tells: self.tells(None),
            waited: self.waited,
        }
    }

    /// `row`, a native rung that kept a pass with the lint rung's Clippy evidence: the evidence is
    /// looked at again at the end of the rung, for the files that Git does not list. Moved or
    /// unverifiable evidence withdraws the pass.
    fn still_lent(&self, row: Row, clippy: &SharedClippy<'_>, lint: &Pick, start: Instant) -> Row {
        let stands = || {
            let unread = |_| "they could not be read again".to_owned();
            let (checked, _) = self.inputs.chosen(lint).map_err(unread)?;
            clippy.confirm(&checked, &self.inputs.repo)
        };
        let Err(what) = stands() else {
            return row;
        };
        let why = format!(
            "the inputs of the lint Clippy that the type check used changed before {} ended: {what}",
            row.step.name()
        );
        Row::outcome(row.step, Err(native_check::drift(why)), start.elapsed())
    }

    /// The rung's native outcome, and the native units whose config files its pick found changed,
    /// when it made one.
    pub(super) fn native(
        &self,
        kind: Kind,
        prepared: Option<&Pick>,
        (clippy, ground): (Option<&mut SharedClippy<'_>>, &mut Ground),
    ) -> Result<NativeOutcome, Left> {
        if let Some(outcome) = pick::nothing(kind, self.asked, &self.inputs.checked) {
            return Ok((Ok(outcome), None));
        }
        let fallback;
        let pick = match prepared {
            Some(pick) => pick,
            None => match self.inputs.native(kind, self.asked) {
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
            &checked,
            &self.inputs.repo,
            pick,
            native_check::Scoped {
                tells: self.tells(Some(kind.name())),
                ..self.scope()
            },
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
        let reached = Reached {
            configs: pick.changed_configs.clone(),
            older: pick.older(),
        };
        Ok((outcome, Some(reached)))
    }

    fn test(
        &self,
        lease: &Lease,
        picked: Result<Picked, Failure>,
        ground: &mut Ground,
        memory: &mut Vec<fastgate_analytics::insights::MemorySample>,
    ) -> Result<run::GateRun, Failure> {
        let picked = picked?;
        let mut reserve = false;
        let outcome = run_selected_tests(&self.inputs.loaded, &picked, || {
            let before = self.ctx.gate_times.map_or(0, |times| lock(times).len());
            let tests = self.tests(self.inputs, &picked);
            let looked = Mark::now();
            let again =
                (!self.answers_hold).then(|| tests.look(self.queue, &self.answered.sampled));
            if let Some(answered) = &again {
                ground.remember(&self.inputs.loaded, &self.inputs.repo, answered);
            }
            let given = match &again {
                Some(answered) => (answered, looked),
                None => (self.answered, self.inputs.mark),
            };
            let outcome = match tests.run(self.ctx, (self.queue, lease), given)? {
                run::GateRun::Done(outcome) => *outcome,
                run::GateRun::ReserveServices => {
                    reserve = true;
                    return Ok(Outcome::new());
                }
            };
            if let Some(times) = self.ctx.gate_times {
                let times = lock(times);
                let own = times[before..].iter();
                memory.extend(own.filter_map(|run| run.memory.clone()).take(128));
            }
            Ok(outcome)
        })?;
        if reserve {
            Ok(run::GateRun::ReserveServices)
        } else {
            Ok(run::GateRun::done(outcome))
        }
    }
}

/// The checks of `picked` that no change leads to.
fn older_of(picked: &Result<Picked, Failure>) -> Older {
    let picked = picked.as_ref().ok();
    picked.map_or_else(Older::new, |picked| older::of(&picked.reasons))
}
