//! Which targets of a run ended green in this checkout and which did not, for the next selection by
//! the changed files.

use super::Work;
use crate::commands::run::Home;
use crate::runview::rows;
use fastgate_cache::ordinary::not_green::{self, End};
use fastgate_run::session::Report;
use fastgate_run::verdict::TargetStatus;
use fastgate_workspace::select::Model;
use serde_json::Value;
use std::collections::BTreeMap;

/// How each target of a run ended.
pub(super) type Ends = BTreeMap<String, TargetStatus>;

/// The ends that the report `doc` of a run tells. One that the user stopped says nothing of a target
/// without a failed case.
pub(super) fn told(doc: &Value, exit: u8) -> Ends {
    let ends = rows(doc, "targets").filter_map(|row| {
        let status = TargetStatus::named(row["status"].as_str()?)?;
        Some((row["name"].as_str()?.to_owned(), status))
    });
    ends.filter(|(_, status)| exit != 130 || *status == TargetStatus::Failed)
        .collect()
}

pub(super) fn of(report: &Report) -> Ends {
    let targets = report.targets.iter();
    targets
        .map(|target| (target.name.clone(), target.status))
        .collect()
}

impl Work<'_> {
    /// Keeps the `ends` of this run in the checkout. A green end of some cases or packages of a target
    /// says nothing of the others, and a filter that found no case in one says nothing at all.
    pub(super) fn keep_ends(&self, home: &Home, ends: &Ends) {
        if self.audit {
            return;
        }
        let model = self.loaded.compiled.model();
        let whole = |name: &str| {
            let mut leaves = self.loaded.config.execution_names(name);
            self.filter.is_none() && !leaves.any(|leaf| self.picked.rust_scopes.contains_key(leaf))
        };
        let ends = ends.iter().flat_map(|(name, status)| match status {
            TargetStatus::Passed if whole(name) => proved(model, name, true),
            TargetStatus::Passed => Vec::new(),
            TargetStatus::NotRun | TargetStatus::NoTests if self.filter.is_some() => Vec::new(),
            _ => proved(model, name, false),
        });
        let ends: Vec<_> = ends.collect();
        not_green::keep((home, self.project), &self.loaded.root, &ends);
    }
}

/// What the end of `name` says. A green one speaks for its parts, and for each target that a full run
/// leaves to it. Any other one speaks for the targets that `name` runs as.
fn proved<'m>(model: &'m Model, name: &'m str, green: bool) -> Vec<End<'m>> {
    let end = |check| End {
        check,
        green,
        files: None,
    };
    if !green {
        let targets = model.run_as(name);
        let known = targets.filter(|name| model.targets.contains_key(*name));
        return known.map(end).collect();
    }
    let parts = model.parts.get(name).into_iter().flatten();
    let covered = model.targets.iter().filter(|(_, target)| {
        let mut covers = target.covered_by.iter();
        covers.any(|by| by.name == name)
    });
    std::iter::once(name)
        .chain(parts.map(String::as_str))
        .chain(covered.map(|(name, _)| name.as_str()))
        .map(end)
        .collect()
}
