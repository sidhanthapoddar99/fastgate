//! Which targets of a run ended green in this checkout and which did not, for the next selection by
//! the changed files.

mod cases;

use super::Work;
use crate::commands::run::Home;
use cases::Leaf;
use fastgate_cache::ordinary::not_green::{self, End};
use fastgate_lang_rust::cargo::may_narrow;
use fastgate_lang_rust::runner::ids::package_of;
use fastgate_run::session::Report;
use fastgate_run::verdict::TargetStatus;
use fastgate_workspace::config::RustScope;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// How each target of a run ended.
pub(super) type Ends = BTreeMap<String, Ended>;

/// How a target ended, and each part of it that tells its own end.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Ended {
    status: TargetStatus,
    leaves: BTreeMap<String, Leaf>,
}

impl From<TargetStatus> for Ended {
    fn from(status: TargetStatus) -> Self {
        Self {
            status,
            leaves: BTreeMap::new(),
        }
    }
}

/// The ends that the report `doc` of a run tells. One that the user stopped says nothing of a target
/// without a failed case.
pub(super) fn told(doc: &Value, exit: u8) -> Ends {
    let ends = cases::ended(doc);
    ends.filter(|(_, end)| exit != 130 || end.status == TargetStatus::Failed)
        .collect()
}

pub(super) fn of(report: &Report) -> Ends {
    let targets = report.targets.iter();
    targets
        .map(|target| (target.name.clone(), target.status.into()))
        .collect()
}

impl Work<'_> {
    /// Keeps the `ends` of this run in the checkout. A green end of some packages of a target speaks
    /// for these. One of chosen cases says nothing of the others, and a filter that found no case in a
    /// target says nothing at all.
    pub(super) fn keep_ends(&self, home: &Home, ends: &Ends) {
        if self.audit {
            return;
        }
        let ends: Vec<_> = ends
            .iter()
            .flat_map(|(name, end)| self.ends_of(name, end))
            .collect();
        not_green::keep((home, self.project), &self.loaded.root, &ends);
    }

    fn ends_of<'e>(&'e self, name: &'e str, end: &'e Ended) -> Vec<End<'e>> {
        let leaves: Vec<_> = self.loaded.config.execution_names(name).collect();
        let scopes = &self.picked.rust_scopes;
        let whole = self.filter.is_none() && !leaves.iter().any(|leaf| scopes.contains_key(*leaf));
        if whole && end.status == TargetStatus::Passed {
            return self.proved(name);
        }
        // A target of parts is as green as they are.
        let own = leaves.len() == 1;
        let leaves = leaves.into_iter().filter(|leaf| own || *leaf != name);
        // A target that nobody could judge lends no part a green end.
        let judged = matches!(end.status, TargetStatus::Passed | TargetStatus::Failed);
        let ends = leaves.filter_map(|leaf| {
            let told = end.leaves.get(leaf);
            if told.is_none() && self.filter.is_some() && !end.leaves.is_empty() {
                return None;
            }
            let status = told.filter(|_| judged).map_or(end.status, Leaf::status);
            self.end_of(leaf, status, told.and_then(Leaf::not_green))
        });
        ends.collect()
    }

    /// The end of one leaf, whose cases that were not green are `cases` where the report names each.
    fn end_of<'e>(
        &'e self,
        leaf: &'e str,
        status: TargetStatus,
        cases: Option<&'e BTreeSet<String>>,
    ) -> Option<End<'e>> {
        let scope = self.picked.rust_scopes.get(leaf);
        let over = scope.map(names);
        let filtered = self.filter.is_some();
        match status {
            TargetStatus::Passed if filtered => return None,
            TargetStatus::NotRun | TargetStatus::NoTests if filtered => return None,
            TargetStatus::Passed => {
                let over = match scope {
                    // One test file says nothing of the rest of its package.
                    Some(RustScope::Integration { .. }) => return None,
                    Some(_) => Some(Cow::Owned(over??)),
                    None => None,
                };
                return Some(End::green(leaf, over));
            }
            _ => {}
        }
        let run = self.loaded.config.runs.get(leaf);
        let cases = cases.filter(|_| run.is_some_and(may_narrow));
        let packages = |cases: &BTreeSet<String>| {
            let packages = cases.iter().map(|case| package_of(case).to_owned());
            packages.collect::<BTreeSet<_>>()
        };
        let over = over.flatten();
        let left = cases.map(packages).or_else(|| over.clone());
        // The cases that a filter left out are as they were.
        let over = if filtered { left.clone() } else { over };
        Some(End {
            check: leaf,
            over: over.map(Cow::Owned),
            left: left.map(Cow::Owned),
        })
    }

    /// What a green end of all of `name` proves: its parts, and each target that a full run leaves to
    /// it, with the parts of that.
    fn proved<'e>(&'e self, name: &'e str) -> Vec<End<'e>> {
        let targets = self.loaded.config.model.targets.iter();
        let covered =
            targets.filter(|(_, target)| target.covered_by.iter().any(|by| by.name == name));
        std::iter::once(name)
            .chain(covered.map(|(name, _)| name.as_str()))
            .flat_map(|name| self.loaded.config.execution_names(name))
            .map(|check| End::green(check, None))
            .collect()
    }
}

/// The names of the packages in `scope`, or `None` when it spells one in another way.
fn names(scope: &RustScope) -> Option<BTreeSet<String>> {
    let name = |spec: &String| {
        let name = spec.split_once('@').map_or(spec.as_str(), |(name, _)| name);
        let plain = |it: char| it.is_ascii_alphanumeric() || matches!(it, '-' | '_');
        name.chars().all(plain).then(|| name.to_owned())
    };
    scope.packages().iter().map(name).collect()
}
