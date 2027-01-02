//! The gate's look at its stored passes before it asks the queue for anything.
//!
//! It runs the worker's own rungs without a grant, so nothing starts. It can say that the whole gate
//! is green, or nothing at all: a unit that is left, a finding, a fault or a doubt goes to the worker,
//! which reports it as ever. Only a gate that has nothing else to run may answer from the day-old
//! pass of a unit that always runs, so only the look here does. It tells and records nothing before
//! it is sure of every rung.

use super::Coordinator;
use super::work::{Left, Work};
use crate::commands::ladder::{
    ground::{Ground, Stage},
    plan::Inputs,
    report::{Again, DayOld, Report, Row},
    run_selected_tests,
};
use crate::commands::native_check::{
    Kind,
    pick::{self, Pick},
};
use crate::commands::run::Tests;
use crate::frame::spec::Failure;
use crate::runview::{EmptyPlan, Picked, empty_tests};
use crate::selection::{asked::Asked, step::Step};
use fastgate_base::RunId;
use fastgate_cache::ordinary::Results;
use fastgate_queue::{Queue, launch::Interrupt};
use fastgate_run::verdict_cache::{Answered, always_runs};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Reuse;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The steps beside the tests that a run takes.
fn beside(asked: &Asked) -> impl Iterator<Item = Step> {
    let steps = asked.steps.iter().copied();
    steps.filter(|step| *step != Step::Test)
}

/// Every unit that the gate selects beside its test targets.
struct Selected {
    /// Both native picks, when both could be made together.
    pair: Option<[Pick; 2]>,
    /// The picks made one by one otherwise. A rung that the config names no unit for has none.
    alone: Vec<(Kind, Option<Pick>)>,
    /// The command units of each step beside the tests. A step without any has none.
    commands: Vec<(Step, Option<Picked>)>,
}

impl Selected {
    /// `None` when any of the selections could not be made, which the worker reports.
    fn of(inputs: &Inputs, asked: &Asked) -> Option<Self> {
        let pair = inputs.native_pair(asked);
        let alone = match pair {
            Some(_) => Vec::new(),
            None => (beside(asked).filter_map(Kind::of_step))
                .map(|kind| match pick::nothing(kind, asked, &inputs.checked) {
                    Some(_) => Some((kind, None)),
                    None => Some((kind, Some(inputs.native(kind, asked).ok()?))),
                })
                .collect::<Option<_>>()?,
        };
        Some(Self {
            pair,
            alone,
            commands: Vec::new(),
        })
    }

    /// Plan command units only if the native tools can all be answered. A joint pick
    /// already discovered the changed configs of every native unit for every rung.
    fn with_commands(mut self, inputs: &Inputs, asked: &Asked) -> Option<Self> {
        for step in beside(asked) {
            let native = self
                .pair
                .as_ref()
                .map(|pair| &pair[0])
                .or_else(|| Kind::of_step(step).and_then(|kind| self.native(kind)));
            let configs = native.map(|pick| &pick.changed_configs);
            let picked = inputs.commands(asked, step, configs).ok()?;
            self.commands.push((step, picked));
        }
        Some(self)
    }

    fn native(&self, kind: Kind) -> Option<&Pick> {
        match &self.pair {
            Some(pair) => Some(kind.of(pair)),
            None => {
                (self.alone.iter()).find_map(|(of, pick)| pick.as_ref().filter(|_| *of == kind))
            }
        }
    }

    /// The targets of each rung's command units.
    fn targets(&self) -> impl Iterator<Item = &[String]> {
        let picked = self.commands.iter();
        picked.map(|(_, picked)| picked.as_ref().map_or(&[][..], |picked| &picked.targets))
    }

    /// Only the lookup uses this joint selection. Each rung keeps its own report and reasons.
    fn together(&self) -> Option<Cow<'_, Picked>> {
        let mut picks = self.commands.iter().filter_map(|(_, pick)| pick.as_ref());
        let mut all = Cow::Borrowed(picks.next()?);
        for picked in picks {
            let all = all.to_mut();
            all.targets.extend_from_slice(&picked.targets);
            all.rust_scopes.extend(picked.rust_scopes.clone());
        }
        Some(all)
    }

    /// Whether stored passes could answer every native unit. A command unit may always keep one.
    fn may_be_answered(&self, inputs: &Inputs, kept: (&Home, &ProjectId)) -> bool {
        let joint = self.pair.iter().flatten();
        let alone = self.alone.iter().filter_map(|(_, pick)| pick.as_ref());
        joint
            .chain(alone)
            .all(|pick| pick.may_be_answered(&inputs.checked, kept))
    }

    fn same(&self, other: &Self) -> bool {
        self.pair == other.pair && self.alone == other.alone && self.targets().eq(other.targets())
    }
}

/// A rung beside the tests that stored passes answer.
struct Found<'s> {
    /// The row of the native checks, or of the built-in check.
    own: Row,
    /// The command units and the passes that answer them.
    commands: Option<(&'s Picked, Answered)>,
    took: Duration,
}

impl Work<'_> {
    /// Each rung beside the tests, when stored passes and the built-in check alone pass them all.
    fn found<'s>(
        &self,
        selected: &'s Selected,
        ground: &mut Ground,
        diagnostics: &mut Vec<fastgate_diag::Diagnostic>,
    ) -> Result<Vec<Found<'s>>, Left> {
        let mut clippy = selected
            .pair
            .as_ref()
            .and_then(|pair| self.shared_clippy(pair));
        let mut found = Vec::new();
        for (step, commands) in &selected.commands {
            let start = Instant::now();
            let _check = fastgate_base::trace::target_span("check_run", step.name());
            let outcome = match Kind::of_step(*step) {
                Some(kind) => {
                    let given = (clippy.as_mut(), &mut *ground);
                    self.native(kind, selected.native(kind), given)?.0
                }
                None => self.own_check(self.inputs),
            };
            let own = Row::outcome(*step, outcome, start.elapsed());
            if !own.status.passes() {
                return Err(Left::default());
            }
            found.push(Found {
                own,
                commands: commands
                    .as_ref()
                    .map(|picked| (picked, Answered::default())),
                took: start.elapsed(),
            });
        }
        if let Some(all) = selected.together() {
            let warnings = self.answers(&all, ground, &mut found)?;
            diagnostics.extend(warnings);
        }
        Ok(found)
    }

    /// All command units share the first look and its confirmation before admission. No
    /// command runs between them. A miss leaves the worker to look again in rung order.
    fn answers(
        &self,
        all: &Picked,
        ground: &mut Ground,
        found: &mut [Found<'_>],
    ) -> Result<Vec<fastgate_diag::Diagnostic>, Left> {
        let tests = self.tests(self.inputs, all);
        self.inputs.repo.offer_listing();
        let mut answered = tests.look_at_all(self.queue, self.drawn);
        ground.remember(&self.inputs.loaded, &self.inputs.repo, &answered);
        let left = answered.left(&all.targets);
        if !left.is_empty() {
            return Err(Left {
                drawn: answered.sampled.clone(),
                commands: Some(Box::new((left, answered))),
            });
        }
        for (picked, own) in found.iter_mut().filter_map(|row| row.commands.as_mut()) {
            ground.runs(picked);
            for name in &picked.targets {
                let pass = answered.passes.remove(name).ok_or_else(Left::default)?;
                own.passes.insert(name.clone(), pass);
            }
        }
        Ok(answered.warnings)
    }

    /// The row of a rung that was found answered. This tells the live view and the history of it.
    fn told(&self, found: Found<'_>) -> Row {
        match found.commands {
            Some((picked, answered)) => {
                let tests = self.tests(self.inputs, picked);
                let outcome = tests.reused(self.ctx, &answered);
                let commands = Row::commands(found.own.step, outcome, found.took);
                found.own.with_commands(commands)
            }
            None => found.own,
        }
    }

    /// The row of the test rung, which the gate's first look settled whole.
    fn told_tests(&self, picked: &Picked) -> Row {
        let start = Instant::now();
        let outcome = run_selected_tests(&self.inputs.loaded, picked, || {
            self.tests(self.inputs, picked)
                .reused(self.ctx, self.answered)
        });
        Row::outcome(Step::Test, outcome, start.elapsed())
    }
}

/// The rows of the rungs that the look answered, or the units it drew.
type Answer = Result<Vec<Row>, BTreeSet<String>>;

/// Whether passes may answer every test target of the gate: `answered` leaves at most targets that
/// always run.
pub(super) fn may_be_whole(tests: &Tests<'_>, answered: &Answered) -> bool {
    let left = tests.left(answered).targets;
    let always = |name: &String| tests.whole && always_runs(tests.loaded, name);
    left.iter().all(always)
}

/// What answers every test target of the gate: `answered`, with the day-old passes of the targets
/// that it leaves. When some of those have to run, their names and the others' passes.
fn answered_whole<'c>(
    tests: &Tests<'_>,
    answered: &'c Answered,
    queue: &Queue,
) -> Result<Cow<'c, Answered>, (Vec<String>, Box<Answered>)> {
    let left = tests.left(answered);
    if left.targets.is_empty() {
        return Ok(Cow::Borrowed(answered));
    }
    let beside = Tests {
        picked: &left,
        ..*tests
    };
    let old = beside.look_at_all(queue, &BTreeSet::new());
    let left = beside.left(&old).targets;
    if !left.is_empty() {
        return Err((left, Box::new(old)));
    }
    let mut all = answered.clone();
    all.passes.extend(old.passes);
    all.warnings.extend(old.warnings);
    Ok(Cow::Owned(all))
}

impl Coordinator<'_, '_> {
    /// The rows of a gate whose test rung `answered` may settle whole, when stored passes answer
    /// every other rung too. Otherwise the units that the look drew for a verification sample.
    /// An interrupted look has no rows.
    pub(super) fn look(
        &self,
        tests: &Tests<'_>,
        answered: &Answered,
        (run, ground, carry): (&RunId, &mut Ground, &mut Option<Box<Answered>>),
        interrupt: &Interrupt,
        report: &mut Report,
    ) -> Result<Answer, Failure> {
        let _span = fastgate_base::trace::span("gate_reuse");
        let none = BTreeSet::new();
        let selected = match self.selected(tests.picked) {
            Some(selected) => selected,
            None => return Ok(Err(none)),
        };
        let answered = match answered_whole(tests, answered, &self.queue) {
            Ok(answered) => answered,
            Err((left, old)) => {
                report.again = Again::of(&self.inputs.loaded, [answered, &old], left);
                return Ok(Err(none));
            }
        };
        let answered = &*answered;
        let work = Work {
            ctx: self.ctx,
            relay: None,
            args: self.args,
            asked: self.asked,
            inputs: self.inputs,
            home: self.home,
            project: self.project,
            queue: &self.queue,
            run,
            command: run,
            lease: None,
            answered,
            answers_hold: true,
            drawn: &none,
            waited: tests.waited,
        };
        ground.runs(tests.picked);
        ground.remember(&self.inputs.loaded, &self.inputs.repo, answered);
        let mut diagnostics = Vec::new();
        let found = match selected
            .as_ref()
            .map(|selected| work.found(selected, ground, &mut diagnostics))
        {
            Some(Err(Left { drawn, commands })) => {
                report.again = commands.and_then(|commands| {
                    let (left, mut beside) = *commands;
                    let loaded = &self.inputs.loaded;
                    let again = Again::of(loaded, [answered, &beside], left);
                    beside.passes.retain(|name, _| !always_runs(loaded, name));
                    beside
                        .glob_reads
                        .retain(|name, _| beside.passes.contains_key(name));
                    if !beside.passes.is_empty() {
                        *carry = Some(Box::new(beside));
                    }
                    again
                });
                return Ok(Err(drawn));
            }
            Some(Ok(found)) => found,
            None => Vec::new(),
        };
        if self.inputs.picks_changes() && !self.still(tests.picked, selected.as_ref()) {
            return Ok(Err(none));
        }
        match work.mixture(ground, Stage::Passes)? {
            // The worker reads the files again, and may find the same passes.
            Some(mixture) if mixture.rewritten => return Ok(Err(none)),
            Some(mixture) => return Err(mixture.why),
            None => {}
        }
        if interrupt.requested() {
            return Ok(Ok(Vec::new()));
        }
        let commands = found.iter().filter_map(|found| found.commands.as_ref());
        let looks = commands.map(|(_, answered)| answered).chain([answered]);
        let day_old = DayOld::of(&self.inputs.loaded, looks);
        let mut rows: Vec<_> = found.into_iter().map(|found| work.told(found)).collect();
        if self.asked.steps.contains(&Step::Test) {
            rows.push(work.told_tests(tests.picked));
        }
        let passed = rows.iter().all(|row| row.status.passes());
        if passed {
            report.add(diagnostics);
            report.day_old = day_old;
        }
        Ok(if passed { Ok(rows) } else { Err(none) })
    }

    /// What the gate selects beside its tests, with nothing for a gate of the tests alone. `None`
    /// when stored passes cannot answer the whole gate, so that no such gate pays for a look.
    fn selected(&self, tests: &Picked) -> Option<Option<Selected>> {
        if self.admission.test_only {
            return (!tests.targets.is_empty()).then_some(None);
        }
        if self.inputs.loaded.config.reuse == Reuse::Nothing
            || self.asked.steps.contains(&Step::Test)
                && empty_tests(tests, &self.inputs.loaded) == Some(EmptyPlan::NoTargets)
            || !Results::holds_a_pass(self.home, self.project)
        {
            return None;
        }
        let selected = Selected::of(self.inputs, self.asked)?;
        if !selected.may_be_answered(self.inputs, (self.home, self.project)) {
            return None;
        }
        selected.with_commands(self.inputs, self.asked).map(Some)
    }

    /// Whether the same changes would select the same work now. A file that Git ignores is no
    /// change that Git names: only the passes that count one say whether it moved during the look.
    fn still(&self, tests: &Picked, before: Option<&Selected>) -> bool {
        let same = |before| {
            Selected::of(self.inputs, self.asked)
                .and_then(|selection| selection.with_commands(self.inputs, self.asked))
                .is_some_and(|now| now.same(before))
        };
        let again = self.inputs.tests(self.asked);
        again.is_ok_and(|again| again.targets == tests.targets) && before.is_none_or(same)
    }
}
