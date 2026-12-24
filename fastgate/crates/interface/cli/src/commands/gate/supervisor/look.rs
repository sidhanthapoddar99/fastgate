//! The gate's look at its stored passes before it asks the queue for anything.
//!
//! It runs the worker's own rungs without a grant, so nothing starts. It can say that the whole gate
//! is green, or nothing at all: a unit that is left, a finding, a fault or a doubt goes to the worker,
//! which reports it as ever. Only a gate that has nothing else to run may answer from the day-old
//! pass of a unit that always runs, so only the look here does. It tells and records nothing before
//! it is sure of every rung.

use super::Coordinator;
use super::work::{Left, NATIVE, Work};
use crate::commands::gate::{
    ground::{Ground, Stage},
    plan::{Inputs, Mode},
    report::{Again, DayOld, RUNGS, Report, Row, TESTS},
    run_selected_tests,
};
use crate::commands::native_check::pick::{self, Pick};
use crate::commands::run::Tests;
use crate::frame::spec::Failure;
use crate::runview::{EmptyPlan, Picked, nothing_to_run};
use fastgate_base::RunId;
use fastgate_cache::ordinary::Results;
use fastgate_queue::{Queue, launch::Interrupt};
use fastgate_run::verdict_cache::{Answered, always_runs};
use fastgate_workspace::config::Reuse;
use fastgate_workspace::select::Rung;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The place of the check rung, which follows the tests.
const CHECK: usize = TESTS + 1;

/// Every unit that the gate selects beside its test targets.
struct Selected {
    /// Both native picks, when both could be made together.
    pair: Option<[Pick; 2]>,
    /// The picks made one by one otherwise. A rung that the config names no unit for has none.
    alone: Vec<Option<Pick>>,
    /// The command units of the lint, the typecheck and the check rung. A rung without any has none.
    commands: Vec<Option<Picked>>,
}

impl Selected {
    /// `None` when any of the selections could not be made, which the worker reports.
    fn of(inputs: &Inputs, mode: &Mode<'_>) -> Option<Self> {
        let pair = inputs.native_pair().ok();
        let alone = match pair {
            Some(_) => Vec::new(),
            None => NATIVE
                .into_iter()
                .map(|(_, kind)| match pick::no_unit(kind, &inputs.checked) {
                    Some(_) => Some(None),
                    None => inputs.native(kind).ok().map(Some),
                })
                .collect::<Option<_>>()?,
        };
        let mut made = Self {
            pair,
            alone,
            commands: Vec::new(),
        };
        let rungs = NATIVE
            .into_iter()
            .map(|(_, kind)| kind.rungs())
            .chain([&[Rung::Check][..]]);
        for (index, rungs) in rungs.enumerate() {
            let configs = made.native(index).map(|pick| &pick.changed_configs);
            let picked = inputs.commands(mode, rungs, configs).ok()?;
            made.commands.push(picked);
        }
        Some(made)
    }

    fn native(&self, index: usize) -> Option<&Pick> {
        match &self.pair {
            Some(pair) => pair.get(index),
            None => self.alone.get(index)?.as_ref(),
        }
    }

    /// The targets of each rung's command units.
    fn targets(&self) -> impl Iterator<Item = &[String]> {
        let picked = self.commands.iter();
        picked.map(|picked| picked.as_ref().map_or(&[][..], |picked| &picked.targets))
    }

    /// Whether stored passes could answer every native unit. A command unit may always keep one.
    fn may_be_answered(&self, inputs: &Inputs) -> bool {
        (0..2)
            .filter_map(|index| self.native(index))
            .all(|pick| pick.may_be_answered(&inputs.checked))
    }

    fn same(&self, other: &Self) -> bool {
        self.pair == other.pair && self.alone == other.alone && self.targets().eq(other.targets())
    }
}

/// A rung beside the tests that stored passes answer.
struct Found<'s> {
    index: usize,
    /// The row of the native checks, or of the built-in check.
    own: Row,
    /// The command units and the passes that answer them.
    commands: Option<(&'s Picked, Answered)>,
    took: Duration,
}

impl Work<'_, '_> {
    /// Each rung beside the tests, when stored passes and the built-in check alone pass them all.
    fn found<'s>(
        &self,
        selected: &'s Selected,
        ground: &mut Ground,
    ) -> Result<Vec<Found<'s>>, Left> {
        let mut clippy = selected
            .pair
            .as_ref()
            .and_then(|pair| self.shared_clippy(pair));
        let rungs = [0, 1, CHECK].into_iter().zip(&selected.commands);
        rungs
            .map(|(index, commands)| {
                let start = Instant::now();
                let _check = fastgate_base::trace::target_span("check_run", RUNGS[index]);
                let own = match NATIVE.get(index) {
                    Some((name, kind)) => {
                        let picked = selected.native(index);
                        let given = (clippy.as_mut(), &mut *ground);
                        let (outcome, _) = self.native(*kind, picked, given)?;
                        Row::outcome(name, outcome, start.elapsed())
                    }
                    None => Row::outcome("check", self.inputs.check(), start.elapsed()),
                };
                if !own.status.passes() {
                    return Err(Left::default());
                }
                let commands = commands.as_ref().map(|picked| {
                    ground.runs(picked);
                    self.answers(picked)
                });
                Ok(Found {
                    index,
                    own,
                    commands: commands.transpose()?,
                    took: start.elapsed(),
                })
            })
            .collect()
    }

    fn answers<'s>(&self, picked: &'s Picked) -> Result<(&'s Picked, Answered), Left> {
        let tests = self.tests(self.inputs, picked);
        self.inputs.repo.offer_listing();
        let answered = tests.look_at_all(self.queue, self.drawn);
        let left = tests.left(&answered).targets;
        if left.is_empty() {
            Ok((picked, answered))
        } else {
            Err(Left {
                drawn: answered.sampled.clone(),
                commands: Some(Box::new((left, answered))),
            })
        }
    }

    /// The row of a rung that was found answered. This tells the live view and the history of it.
    fn told(&self, found: Found<'_>) -> (usize, Row) {
        let row = match found.commands {
            Some((picked, answered)) => {
                let tests = self.tests(self.inputs, picked);
                let outcome = tests.reused(self.ctx, &answered);
                found
                    .own
                    .with_commands(Row::outcome("run", outcome, found.took))
            }
            None => found.own,
        };
        (found.index, row)
    }

    /// The row of the test rung, which the gate's first look settled whole.
    fn told_tests(&self, picked: &Picked) -> (usize, Row) {
        let start = Instant::now();
        let outcome = run_selected_tests(picked, || {
            self.tests(self.inputs, picked)
                .reused(self.ctx, self.answered)
        });
        (TESTS, Row::outcome("run", outcome, start.elapsed()))
    }
}

/// The rows of the rungs that the look answered, by their index, or the units it drew.
type Answer = Result<Vec<(usize, Row)>, BTreeSet<String>>;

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
        (run, ground): (&RunId, &mut Ground),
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
            args: self.args,
            mode: self.mode,
            inputs: self.inputs,
            home: self.home,
            project: self.project,
            queue: &self.queue,
            run,
            lease: None,
            answered,
            answers_hold: true,
            drawn: &none,
        };
        ground.runs(tests.picked);
        let found = match selected
            .as_ref()
            .map(|selected| work.found(selected, ground))
        {
            Some(Err(Left { drawn, commands })) => {
                report.again = commands.and_then(|commands| {
                    let (left, beside) = *commands;
                    Again::of(&self.inputs.loaded, [answered, &beside], left)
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
        rows.push(work.told_tests(tests.picked));
        let passed = rows.iter().all(|(_, row)| row.status.passes());
        if passed {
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
            || nothing_to_run(tests) == Some(EmptyPlan::NoTargets)
            || !Results::holds_a_pass(self.home, self.project)
        {
            return None;
        }
        let selected = Selected::of(self.inputs, self.mode)?;
        selected
            .may_be_answered(self.inputs)
            .then_some(Some(selected))
    }

    /// Whether the same changes would select the same work now. A file that Git ignores is no
    /// change that Git names: only the passes that count one say whether it moved during the look.
    fn still(&self, tests: &Picked, before: Option<&Selected>) -> bool {
        let same =
            |before| Selected::of(self.inputs, self.mode).is_some_and(|now| now.same(before));
        let again = self.inputs.tests(self.mode);
        again.is_ok_and(|again| again.targets == tests.targets) && before.is_none_or(same)
    }
}
