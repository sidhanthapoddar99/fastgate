//! Who reads a listed file: the units, of every rung, that an edit of it gives a reason to run.
//!
//! It is for a caller that has units running or done and asks whether a file that moved beside them
//! matters. So it answers by the changed paths alone: a unit that a selection takes because it
//! cannot be sure, such as one behind a local config layer, is no reader for that.

use super::unseen::{self, Candidates};
use crate::frame::spec::Failure;
use fastgate_lang_rust::cargo::Widen;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{self, Changes, Plan, Rung};
use std::collections::{BTreeMap, BTreeSet};

const RUNGS: [Rung; 5] = [
    Rung::Format,
    Rung::Lint,
    Rung::Typecheck,
    Rung::Test,
    Rung::Check,
];

/// Each unit that reads one of a set of files, with those files, as the [`Changes`] name them.
#[derive(Default)]
pub(crate) struct Readers(BTreeMap<String, BTreeSet<String>>);

impl Readers {
    /// The readers of `changes`. A unit that only runs by name is among them where a rule or a read
    /// of the config leads to it.
    pub(crate) fn of(loaded: &Loaded, repo: &Repo, changes: &Changes) -> Result<Self, Failure> {
        let compiled = &loaded.compiled;
        let links = repo.tracked_links()?;
        let listed = unseen::listed(loaded, &Candidates::new(repo, &links), changes);
        let changed = select::select(compiled, changes)?;
        let mut found = Self(changed.reached.clone());
        let all = changes.paths.iter().chain(&changes.outside);
        for (unit, reason) in listed.reasons() {
            match reason.path {
                Some(path) => found.add(&unit, path),
                None => all.clone().for_each(|path| found.add(&unit, path.clone())),
            }
        }
        let mut widen = Widen::new(loaded, changes, Some(&repo.top));
        for rung in RUNGS {
            let plan = match rung {
                Rung::Test => changed.clone(),
                _ => widen.plan(changed.clone(), false),
            };
            let plan = select::for_rung(compiled, plan, rung)?;
            let asked = (rung, None);
            let reasons = listed.reasons();
            let plan = select::with_unseen(compiled, plan, asked, reasons, &listed.settled);
            found.planned(plan, all.clone());
        }
        // A boundary is reached as well, and reads nothing itself.
        found.retain(|name| loaded.config.model.targets.contains_key(name));
        Ok(found)
    }

    fn planned<'p>(&mut self, plan: Plan, all: impl Iterator<Item = &'p String> + Clone) {
        let covered = plan.covered.into_iter().map(|covered| covered.target);
        for unit in plan.run.into_iter().chain(covered) {
            for reason in unit.reasons {
                match reason.path {
                    Some(path) => self.add(&unit.name, path),
                    None => all
                        .clone()
                        .for_each(|path| self.add(&unit.name, path.clone())),
                }
            }
        }
    }

    /// Forgets each unit that `keep` does not accept.
    pub(crate) fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.0.retain(|unit, _| keep(unit));
    }

    pub(crate) fn add(&mut self, unit: &str, path: String) {
        self.0.entry(unit.to_owned()).or_default().insert(path);
    }

    /// The units that read `file`.
    pub(crate) fn of_file<'r>(&'r self, file: &'r str) -> impl Iterator<Item = &'r str> {
        let all = self.0.iter();
        all.filter(move |(_, files)| files.contains(file))
            .map(|(unit, _)| unit.as_str())
    }
}
