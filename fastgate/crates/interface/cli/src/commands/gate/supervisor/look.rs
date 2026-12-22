//! The gate's look at its stored passes before it asks the queue for anything.
//!
//! It runs the worker's own rungs without a grant, so nothing starts. It can say that the whole gate
//! is green, or nothing at all: a unit that is left, a finding, a fault or a doubt goes to the worker,
//! which reports it as ever.

use super::work::{Left, Work};
use super::{Coordinator, fault};
use crate::commands::gate::{
    limits,
    plan::{Inputs, Mode},
    report::{RUNGS, Row, TESTS},
};
use crate::commands::native_check::{
    Kind,
    pick::{self, Pick},
};
use crate::commands::run::Tests;
use crate::frame::spec::Failure;
use crate::runview::Picked;
use fastgate_base::RunId;
use fastgate_cache::ordinary::Results;
use fastgate_run::verdict_cache::Answered;
use fastgate_workspace::config::Reuse;
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::select::Rung;
use std::collections::BTreeSet;

/// Every unit that the gate selects beside its test targets.
struct Selected {
    /// Both native picks, when both could be made together.
    pair: Option<[Pick; 2]>,
    /// The picks made one by one otherwise. A rung that the config names no unit for has none.
    alone: Vec<Option<Pick>>,
    /// The command units of the lint, the typecheck and the check rung.
    commands: Vec<Vec<String>>,
}

impl Selected {
    /// `None` when any of the selections could not be made, which the worker reports.
    fn of(inputs: &Inputs, mode: &Mode<'_>) -> Option<Self> {
        const NATIVE: [Kind; 2] = [Kind::Lint, Kind::Typecheck];
        let pair = inputs.native_pair().ok();
        let alone = match pair {
            Some(_) => Vec::new(),
            None => NATIVE
                .into_iter()
                .map(|kind| match pick::no_unit(kind, &inputs.checked) {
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
            .map(Kind::rungs)
            .into_iter()
            .chain([&[Rung::Check][..]]);
        for (index, rungs) in rungs.enumerate() {
            let configs = made.native(index).map(|pick| &pick.changed_configs);
            let picked = inputs.commands(mode, rungs, configs).ok()?;
            made.commands
                .push(picked.map_or_else(Vec::new, |picked| picked.targets));
        }
        Some(made)
    }

    fn native(&self, index: usize) -> Option<&Pick> {
        match &self.pair {
            Some(pair) => pair.get(index),
            None => self.alone.get(index)?.as_ref(),
        }
    }

    /// Whether stored passes could answer every unit.
    fn may_be_answered(&self, inputs: &Inputs) -> bool {
        let target = |name: &String| inputs.loaded.project.target.get(name);
        let never = |name: &String| {
            target(name).is_some_and(|unit| unit.value.cache_inputs == CacheInputs::Never)
        };
        (0..2)
            .filter_map(|index| self.native(index))
            .all(|pick| pick.may_be_answered(&inputs.checked))
            && !self.commands.iter().flatten().any(never)
    }

    fn same(&self, other: &Self) -> bool {
        self.pair == other.pair && self.alone == other.alone && self.commands == other.commands
    }
}

/// The rows of the rungs that the look answered, by their index, or the units it drew.
type Answer = Result<Vec<(usize, Row)>, BTreeSet<String>>;

impl Coordinator<'_, '_> {
    /// The rows of a gate whose test rung `answered` settles whole, when stored passes answer
    /// every other rung too. Otherwise the units that the look drew for a verification sample.
    pub(super) fn look(
        &self,
        tests: &Tests<'_>,
        answered: &Answered,
        (run, binding): (&RunId, &str),
    ) -> Result<Answer, Failure> {
        let _span = fastgate_base::trace::span("gate_reuse");
        let left = || Ok(Err(BTreeSet::new()));
        let inputs = self.inputs;
        let (rungs, selected) = if self.admission.test_only {
            if tests.picked.targets.is_empty() {
                return left();
            }
            (TESTS..TESTS + 1, None)
        } else {
            if inputs.loaded.config.reuse == Reuse::Nothing
                || !Results::holds_a_pass(self.home, self.project)
            {
                return left();
            }
            let selected = Selected::of(inputs, self.mode);
            match selected.filter(|selected| selected.may_be_answered(inputs)) {
                Some(selected) => (0..RUNGS.len(), Some(selected)),
                None => return left(),
            }
        };
        let none = BTreeSet::new();
        let work = Work {
            ctx: self.ctx,
            args: self.args,
            mode: self.mode,
            inputs,
            home: self.home,
            project: self.project,
            queue: &self.queue,
            run,
            lease: None,
            answered,
            drawn: &none,
            moved: std::cell::Cell::new(false),
        };
        let pair = selected
            .as_ref()
            .and_then(|selected| selected.pair.as_ref());
        let rows = match work.look(tests.picked, pair, rungs) {
            Ok(rows) => rows,
            Err(Left(drawn)) => return Ok(Err(drawn)),
        };
        let still = self.still(tests.picked, selected.as_ref(), binding)?;
        Ok(if still { Ok(rows) } else { Err(none) })
    }

    /// Whether the gate would select the same work now. No process ran, but a file may have changed
    /// during the look, and another checkout may have learned that a unit reads more.
    fn still(
        &self,
        tests: &Picked,
        before: Option<&Selected>,
        binding: &str,
    ) -> Result<bool, Failure> {
        let now = Inputs::load(self.args, self.mode)?;
        let again = now.tests(self.mode);
        let digest = now.binding(again.as_ref().ok())?;
        if limits::bind(&digest, self.mode, self.admission.cap) != binding {
            return Err(fault(
                "the gate plan changed while its stored passes were read",
            ));
        }
        let same = |before| Selected::of(&now, self.mode).is_some_and(|now| now.same(before));
        Ok(again?.targets == tests.targets && before.is_none_or(same))
    }
}
