//! What `fastgate run` is asked to check: the kinds of check, the checks by name, and the changes
//! that narrow both. Every part of a run that selects something asks here whether it takes a check.

use super::step::{Step, listed};
use crate::frame::spec::Failure;
use crate::frame::usage_error::quote;
use crate::runview::resolve_name;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::cli::USAGE, codes::run::UNKNOWN_TARGET};
use fastgate_workspace::config::{Loaded, RunKind};
use fastgate_workspace::select::{SelectionKind, Target};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asked {
    /// The kinds of check, in the order that a run takes them.
    pub(crate) steps: Vec<Step>,
    pub(crate) names: Option<Names>,
    /// The ref whose changes narrow the rest.
    pub(crate) since: Option<String>,
    /// Whether the checks with `when: asked` run too.
    pub(crate) everything: bool,
    /// Whether `--only` chose the kinds.
    pub(crate) only: bool,
    pub(crate) cases: Cases,
    /// The lints that check the types too, in a run of the types without the lints: they stand for
    /// the type check of their code.
    lent: BTreeSet<String>,
}

/// Which cases of the tests it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Cases {
    All,
    Filter,
    Case,
}

impl Cases {
    fn of(args: &ArgMatches) -> Self {
        if args.contains_id("case") {
            Self::Case
        } else if args.contains_id("filter") {
            Self::Filter
        } else {
            Self::All
        }
    }

    /// The flag that chose them.
    pub(crate) const fn flag(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Filter => Some("--filter"),
            Self::Case => Some("--case"),
        }
    }
}

/// The checks that the command line names, by themselves or through their boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Names {
    /// The words as somebody typed them, each once.
    pub(crate) typed: Vec<String>,
    /// What they name, in their order, each once.
    checks: Vec<String>,
    /// Those of the named boundaries that run only when somebody asks for them.
    pub(crate) asked: Vec<String>,
}

impl Asked {
    pub(crate) fn of(args: &ArgMatches, loaded: &Loaded) -> Result<Self, Failure> {
        let only = Step::chosen(args);
        let cases = Cases::of(args);
        if let Some(flag) = cases.flag()
            && !only.is_empty()
            && !only.contains(&Step::Test)
        {
            let why = format!(
                "`{flag}` picks cases of the tests, and `--only {}` leaves the tests out",
                joined(&only)
            );
            return Err(Diagnostic::error(&USAGE, why).into());
        }
        let wanted = match (only.is_empty(), cases) {
            (false, _) => only.clone(),
            (true, Cases::All) => Step::ALL.into(),
            (true, _) => [Step::Test].into(),
        };
        let typed = args.get_many::<String>("targets").into_iter().flatten();
        let mut asked = Self {
            steps: wanted.iter().copied().collect(),
            names: None,
            since: args.get_one::<String>("changed").cloned(),
            everything: args.get_flag("all"),
            only: !only.is_empty(),
            cases,
            lent: BTreeSet::new(),
        };
        let mut typed: Vec<String> = typed.cloned().collect();
        let mut seen = BTreeSet::new();
        typed.retain(|word| seen.insert(word.clone()));
        if typed.is_empty() {
            asked.lent = asked.lent_by(loaded, None);
            return Ok(asked);
        }
        asked.take_names(loaded, typed, &wanted)?;
        Ok(asked)
    }

    /// The whole project, or what the changes since a ref reach of it.
    pub(crate) fn project(since: Option<&str>) -> Self {
        Self {
            steps: Step::ALL.into(),
            names: None,
            since: since.map(str::to_owned),
            everything: false,
            only: false,
            cases: Cases::All,
            lent: BTreeSet::new(),
        }
    }

    fn take_names(
        &mut self,
        loaded: &Loaded,
        typed: Vec<String>,
        wanted: &BTreeSet<Step>,
    ) -> Result<(), Failure> {
        let config = &loaded.config;
        let known: BTreeSet<&String> = config.runs.keys().chain(config.checks.keys()).collect();
        let known: Vec<String> = known.into_iter().cloned().collect();
        let (mut names, mut faults) = (Names::default(), Vec::new());
        for word in &typed {
            let found = if loaded.project.boundary.contains_key(word) {
                self.of_boundary(loaded, word, wanted, &mut names)
            } else {
                resolve_name(word, &known)
                    .and_then(|name| self.one(loaded, name, wanted))
                    .map(|name| names.checks.push(name))
            };
            faults.extend(found.err().map(|fault| *fault));
        }
        if !faults.is_empty() {
            return Err(Failure(faults));
        }
        let mut seen = BTreeSet::new();
        names.checks.retain(|name| seen.insert(name.clone()));
        names.asked.retain(|name| !seen.contains(name));
        names.asked.sort();
        names.asked.dedup();
        names.typed = typed;
        let mut steps: BTreeSet<Step> = names.checks.iter().map(|n| step_of(loaded, n)).collect();
        if !self.lent.is_empty() {
            steps.insert(Step::Typecheck);
        }
        self.steps = steps.into_iter().collect();
        self.names = Some(names);
        Ok(())
    }

    /// One check by its own name, whatever its `when` says.
    fn one(
        &self,
        loaded: &Loaded,
        name: String,
        wanted: &BTreeSet<Step>,
    ) -> fastgate_diag::Result<String> {
        let step = step_of(loaded, &name);
        let refused = |why: String| Err(Diagnostic::error(&USAGE, why).boxed());
        if let Some(flag) = self.cases.flag().filter(|_| !self.only) {
            // A command of another kind can write a report of cases too.
            return match loaded.config.runs.contains_key(&name) {
                true => Ok(name),
                false => refused(format!("`{name}` has no cases for `{flag}` to pick")),
            };
        }
        if wanted.contains(&step) {
            return Ok(name);
        }
        refused(format!(
            "`{name}` is one of the {}, and `--only {}` leaves it out",
            step.word(),
            joined(wanted)
        ))
    }

    /// The checks of `boundary` that run by themselves, of the `wanted` kinds.
    fn of_boundary(
        &mut self,
        loaded: &Loaded,
        boundary: &str,
        wanted: &BTreeSet<Step>,
        names: &mut Names,
    ) -> fastgate_diag::Result<()> {
        let (mut held, mut asked) = checks_of(loaded, boundary);
        held.retain(|name| wanted.contains(&step_of(loaded, name)));
        asked.retain(|name| wanted.contains(&step_of(loaded, name)));
        let lent = self.lent_by(loaded, Some(boundary));
        if held.is_empty() && lent.is_empty() {
            return Err(nothing_of(boundary, wanted, &asked));
        }
        self.lent.extend(lent);
        names.checks.extend(held);
        names.asked.extend(asked);
        Ok(())
    }

    /// The lints that stand for a type check, of one boundary or of all, in a run that takes the
    /// types and not the lints.
    fn lent_by(&self, loaded: &Loaded, boundary: Option<&str>) -> BTreeSet<String> {
        if !self.steps.contains(&Step::Typecheck) || self.steps.contains(&Step::Lint) {
            return BTreeSet::new();
        }
        let found = loaded.checks_for(Step::Typecheck.name(), boundary);
        let found = found.into_iter().filter(|name| {
            let targets = &loaded.config.model.targets;
            loaded.config.checks.contains_key(*name)
                && step_of(loaded, name) != Step::Typecheck
                && targets.get(*name).is_some_and(|target| {
                    self.everything || target.selection != SelectionKind::OptIn
                })
        });
        found.map(str::to_owned).collect()
    }

    /// Whether the run takes this check on `step`, before the changes narrow it.
    pub(crate) fn takes(&self, step: Step, name: &str, target: &Target) -> bool {
        if step == Step::Typecheck && self.lent.contains(name) {
            return true;
        }
        Step::of(target.rung) == step
            && self.steps.contains(&step)
            && match &self.names {
                Some(names) => names.checks.iter().any(|check| check == name),
                None => self.everything || target.selection != SelectionKind::OptIn,
            }
    }

    /// Whether the run takes this check at all, before the changes narrow it.
    pub(crate) fn holds(&self, name: &str, target: &Target) -> bool {
        self.takes(Step::of(target.rung), name, target) || self.lent.contains(name)
    }

    /// The names of the checks that it takes on `step`: those that somebody typed in that order, and
    /// the others in the order of the config.
    pub(crate) fn on<'a>(
        &'a self,
        loaded: &'a Loaded,
        step: Step,
    ) -> impl Iterator<Item = &'a String> {
        let targets = &loaded.config.model.targets;
        let typed: &[String] = self.names.as_ref().map_or(&[], |names| &names.checks);
        let others = targets.keys().filter(move |name| !typed.contains(name));
        typed.iter().chain(others).filter(move |name| {
            let target = targets.get(*name);
            target.is_some_and(|target| self.takes(step, name, target))
        })
    }

    /// Whether it takes every check of `step` that runs by itself, and not some by name.
    pub(crate) fn whole(&self, step: Step) -> bool {
        self.names.is_none() && self.steps.contains(&step)
    }

    /// The command line that asks for the same again, where `start` is the command and its config.
    pub(crate) fn typed(&self, start: &str) -> String {
        let names = self.names.iter().flat_map(|names| &names.typed);
        let mut line: Vec<String> = vec![start.to_owned()];
        line.extend(names.map(|name| quote(name)));
        line.extend(self.only.then(|| self.only_flag()));
        line.extend(self.everything.then(|| "--all".to_owned()));
        let since = self.since.as_ref();
        line.extend(since.map(|since| format!("--delta {}", quote(since))));
        line.join(" ")
    }

    /// `--only lint,types`, for the kinds that it takes.
    pub(crate) fn only_flag(&self) -> String {
        let words: Vec<_> = self.steps.iter().map(|step| step.word()).collect();
        format!("--only {}", words.join(","))
    }

    /// Whether it takes each kind of check, and none by name.
    pub(crate) fn every_kind(&self) -> bool {
        self.names.is_none() && self.steps == Step::ALL
    }

    /// Whether a day-old pass may answer the checks that always run, and whether they keep one: in a
    /// run of several kinds that names no check. Whoever names one wants it to run.
    pub(crate) fn takes_day_old(&self) -> bool {
        self.names.is_none() && self.steps.len() > 1
    }

    pub(crate) fn tests_alone(&self) -> bool {
        self.steps == [Step::Test]
    }

    /// Whether the test runner alone can do all of it: the tests, or checks of one other kind that
    /// are commands. Such a run needs no look at the whole checkout and no order of its kinds.
    pub(crate) fn for_the_runner(&self, loaded: &Loaded) -> bool {
        let runs = |name: &String| loaded.config.runs.contains_key(name);
        let named = || {
            let names = self.names.as_ref();
            names.is_some_and(|names| self.lent.is_empty() && names.checks.iter().all(runs))
        };
        self.cases != Cases::All || self.tests_alone() || (self.steps.len() == 1 && named())
    }
}

fn step_of(loaded: &Loaded, name: &str) -> Step {
    let target = loaded.config.model.targets.get(name);
    target.map_or(Step::Test, |target| Step::of(target.rung))
}

fn joined(steps: &BTreeSet<Step>) -> String {
    let words: Vec<_> = steps.iter().map(|step| step.word()).collect();
    words.join(",")
}

/// The checks of a boundary that run by themselves, and those with `when: asked`. A part belongs to
/// the target that runs it.
fn checks_of(loaded: &Loaded, boundary: &str) -> (Vec<String>, Vec<String>) {
    let config = &loaded.config;
    let opt_in = |name: &str| {
        let target = config.model.targets.get(name);
        target.is_some_and(|target| target.selection == SelectionKind::OptIn)
    };
    let (mut part_of_held, mut part_of_any) = (BTreeSet::new(), BTreeSet::new());
    for (name, run) in &config.runs {
        if let RunKind::Parts(parts) = &run.kind {
            part_of_any.extend(parts.iter());
            part_of_held.extend(parts.iter().filter(|_| !opt_in(name)));
        }
    }
    // Boundaries can share a lint, a format or a type check.
    let native = [Step::Lint, Step::Typecheck].into_iter().flat_map(|step| {
        let rungs = step.rungs().iter();
        let names = rungs.flat_map(|rung| loaded.checks_for(rung.name(), Some(boundary)));
        names.filter(move |name| step_of(loaded, name) == step)
    });
    let shared: BTreeSet<&str> = native.collect();
    let owned = |name: &str| super::boundaries::of(loaded, name) == Some(boundary);
    let (mut held, mut asked) = (Vec::new(), Vec::new());
    for name in config.runs.keys().chain(config.checks.keys()) {
        if !owned(name) && !shared.contains(name.as_str()) {
            continue;
        }
        if !opt_in(name) || part_of_held.contains(name) {
            held.push(name.clone());
        } else if !part_of_any.contains(name) {
            asked.push(name.clone());
        }
    }
    (held, asked)
}

fn nothing_of(boundary: &str, wanted: &BTreeSet<Step>, asked: &[String]) -> Box<Diagnostic> {
    let words: Vec<_> = wanted.iter().map(|step| step.word()).collect();
    let words = match words.len() {
        4 => "checks".to_owned(),
        _ => listed(&words),
    };
    let Some(first) = asked.first() else {
        let cause = format!("boundary `{boundary}` has no {words}");
        return Diagnostic::error(&UNKNOWN_TARGET, cause).boxed();
    };
    let cause = format!(
        "boundary `{boundary}` has only `when: asked` {words}: {}",
        asked.join(", ")
    );
    let note = format!(
        "run one by name, such as `fastgate run {first}`, or run everything with `fastgate run --all`"
    );
    Diagnostic::error(&UNKNOWN_TARGET, cause).note(note).boxed()
}
