//! The files that a change selects a target for though its own boundaries do not hold them. The
//! selection says whose a path is, so that a file whose edit selects a target counts in that
//! target's key too. A file that Git ignores is no part of any change, so nothing gives one here.

use super::covered_units;
use crate::Unkeyable;
use crate::globs::GlobScope;
use fastgate_workspace::boundary::{Tracking, lanes};
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::select::{Compiled, RuleOrigin, deciding_rules};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The rules that lead to some targets from outside their boundaries: a `[[rule]]`, and the
/// boundary of a target whose `reaches` names them, that they follow or that they cover.
pub(crate) struct Owned {
    compiled: Compiled,
    /// The project's folder, relative to the checkout's top, where the globs begin.
    prefix: PathBuf,
    rules: BTreeSet<usize>,
    /// The globs of the boundaries among them.
    boundaries: GlobScope,
    /// The globs of the others, which hold only where no boundary counts a path.
    explicit: GlobScope,
}

impl Owned {
    pub(crate) fn new(
        (project, compiled): (&ProjectFile, &Compiled),
        prefix: &Path,
        targets: &BTreeSet<&str>,
    ) -> Result<Self, Unkeyable> {
        let (model, leads) = (compiled.model(), compiled.leads());
        let mut rules = BTreeSet::new();
        for target in targets {
            let units = covered_units(compiled, &BTreeSet::from([*target]));
            let leading = units.iter().filter_map(|unit| leads.rules.get(*unit));
            let lanes = lanes(project, target);
            let held = |rule: usize| match &model.rules[rule].origin {
                RuleOrigin::Boundary { name, .. } => lanes.contains(name),
                _ => false,
            };
            rules.extend(leading.flatten().copied().filter(|rule| !held(*rule)));
        }
        let globs = |boundary: bool| {
            let rules = rules.iter().map(|rule| &model.rules[*rule]);
            let of =
                rules.filter(|rule| matches!(rule.origin, RuleOrigin::Boundary { .. }) == boundary);
            GlobScope::new(&of.flat_map(|rule| rule.paths.clone()).collect::<Vec<_>>())
        };
        Ok(Self {
            compiled: compiled.clone(),
            prefix: prefix.to_owned(),
            boundaries: globs(true)?,
            explicit: globs(false)?,
            rules,
        })
    }

    pub(crate) fn prefix(&self) -> &Path {
        &self.prefix
    }

    pub(crate) fn nothing(&self) -> bool {
        self.rules.is_empty()
    }

    pub(crate) fn compiled(&self) -> &Compiled {
        &self.compiled
    }

    /// The rules that decide whose `path` is, relative to the checkout's top.
    pub(crate) fn deciding(&self, path: &Path, tracking: Tracking) -> Vec<usize> {
        let own = path.strip_prefix(&self.prefix).ok();
        let own = own.and_then(fastgate_base::path::slashes);
        own.map_or_else(Vec::new, |own| {
            deciding_rules(&self.compiled, &own, tracking)
        })
    }

    /// Whether any of `rules`, those that decide a file, leads to the targets.
    pub(crate) fn takes(&self, rules: &[usize]) -> bool {
        rules.iter().any(|rule| self.rules.contains(rule))
    }

    /// Whether the folder `own` of the project may hold a file that leads to the targets.
    pub(crate) fn may_hold(&self, own: &Path) -> bool {
        self.boundaries.can_contain(own) || self.explicit.can_contain(own)
    }

    /// Whether the link at `path` leads to the targets, or a glob goes on below it, whatever is
    /// left out there. One that another boundary counts is that boundary's, with all behind it.
    pub(crate) fn reaches(&self, path: &Path) -> bool {
        let Ok(own) = path.strip_prefix(&self.prefix) else {
            return false;
        };
        if self.nothing() {
            return false;
        }
        let rules = self.deciding(path, Tracking::Tracked);
        let boundary = |rule: &usize| {
            let origin = &self.compiled.model().rules[*rule].origin;
            matches!(origin, RuleOrigin::Boundary { .. })
        };
        self.takes(&rules)
            || self.boundaries.can_contain(own)
            || !rules.iter().any(boundary) && self.explicit.can_contain(own)
    }
}
