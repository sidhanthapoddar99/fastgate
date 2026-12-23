//! The files that a change selects a target for though its own boundaries do not hold them. The
//! selection says whose a path is, so that a file whose edit selects a target counts in that
//! target's key too. A file that Git ignores is no part of any change, so nothing gives one here.

use crate::Unkeyable;
use crate::globs::GlobScope;
use fastgate_workspace::boundary::{Tracking, lanes};
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::select::{Compiled, Model, Pattern, RuleOrigin, Suite, deciding_rules};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What leads to some targets from outside their boundaries: a `[[rule]]`, the boundary of a
/// target whose `reaches` names them, that they follow or that they cover, and the word of a
/// `parts` target that runs them.
pub(crate) struct Owned {
    compiled: Compiled,
    /// The project's folder, relative to the checkout's top, where the globs begin.
    prefix: PathBuf,
    own: Leading,
    /// By their places in [`Leads::suites`](fastgate_workspace::select::Leads::suites).
    suites: Vec<(usize, Shared)>,
}

/// Some rules, and some globs that hold whatever the rules say.
struct Leading {
    rules: BTreeSet<usize>,
    /// The globs of the boundaries among the rules.
    boundaries: GlobScope,
    /// The globs of the others, which hold only where no boundary counts a path.
    explicit: GlobScope,
    globs: GlobScope,
}

/// What leads to a `parts` target, and what its parts hold of that by their own declarations.
struct Shared {
    suite: Leading,
    parts: Leading,
}

impl Owned {
    pub(crate) fn new(
        (project, compiled): (&ProjectFile, &Compiled),
        prefix: &Path,
        targets: &BTreeSet<&str>,
    ) -> Result<Self, Unkeyable> {
        let (model, leads) = (compiled.model(), compiled.leads());
        let (mut rules, mut listed) = (BTreeSet::new(), Vec::new());
        for target in targets {
            let Some(led) = leads.to(target) else {
                continue;
            };
            let lanes = lanes(project, target);
            let held = |rule: usize| match &model.rules[rule].origin {
                RuleOrigin::Boundary { name, .. } => lanes.contains(name),
                _ => false,
            };
            rules.extend(led.rules.iter().copied().filter(|rule| !held(*rule)));
            listed.extend(led.listed.iter().cloned());
        }
        let suites = leads.suites().iter().enumerate();
        let suites = suites.filter(|(_, suite)| targets.iter().any(|name| suite.runs(name)));
        let suites = suites.map(|(at, suite)| Ok((at, Shared::new(model, suite)?)));
        Ok(Self {
            compiled: compiled.clone(),
            prefix: prefix.to_owned(),
            own: Leading::new(model, rules, &listed)?,
            suites: suites.collect::<Result<_, Unkeyable>>()?,
        })
    }

    pub(crate) fn prefix(&self) -> &Path {
        &self.prefix
    }

    pub(crate) fn nothing(&self) -> bool {
        self.own.nothing() && self.suites.is_empty()
    }

    pub(crate) fn compiled(&self) -> &Compiled {
        &self.compiled
    }

    /// The rules that decide whose `path` is, relative to the checkout's top.
    pub(crate) fn deciding(&self, path: &Path, tracking: Tracking) -> Vec<usize> {
        deciding((&self.compiled, &self.prefix), path, tracking)
    }

    fn within<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        path.strip_prefix(&self.prefix).ok()
    }

    /// Whether the file at `path`, which `rules` decide, leads to the targets, whatever their
    /// `parts` targets say of it.
    pub(crate) fn takes(&self, path: &Path, rules: &[usize]) -> bool {
        self.within(path)
            .is_some_and(|own| self.own.takes(own, rules))
    }

    /// Whether the file at `path`, which `rules` decide, leads to the targets or to all the parts
    /// that they are among. With no rules, whether a glob does so whatever the rules say.
    pub(crate) fn counts(&self, path: &Path, rules: &[usize]) -> bool {
        self.takes(path, rules) || self.suites().any(|(_, takes)| takes(path, rules))
    }

    /// The `parts` targets that run one of the targets, each with whether the file at `path`,
    /// which `rules` decide, leads to it and to none of its parts, and so counts for all of them.
    pub(crate) fn suites(&self) -> impl Iterator<Item = (usize, impl Fn(&Path, &[usize]) -> bool)> {
        self.suites.iter().map(|(at, shared)| {
            let takes = |path: &Path, rules: &[usize]| {
                self.within(path).is_some_and(|own| {
                    shared.suite.takes(own, rules) && !shared.parts.takes(own, rules)
                })
            };
            (*at, takes)
        })
    }

    /// Whether `own` of the project may lead to the targets, or a file in it if it is a folder.
    pub(crate) fn may_hold(&self, own: &Path) -> bool {
        let suites = self.suites.iter().map(|(_, shared)| &shared.suite);
        let mut all = std::iter::once(&self.own).chain(suites);
        all.any(|leading| leading.may_hold(own))
    }

    /// Whether the link at `path` leads to the targets, or a glob goes on below it, whatever is
    /// left out there. One that another boundary counts is that boundary's, with all behind it. A
    /// link that a part takes is that part's, and one where a part only names a file is not.
    pub(crate) fn reaches(&self, path: &Path) -> bool {
        // Most paths lie where nothing leads to the targets, and the rules cost more to ask.
        let Some(own) = self.within(path).filter(|own| self.may_hold(own)) else {
            return false;
        };
        let rules = self.deciding(path, Tracking::Tracked);
        let boundary = rules
            .iter()
            .any(|rule| of_boundary(self.compiled.model(), *rule));
        let reaches = |leading: &Leading| leading.reaches(own, (&rules, boundary));
        let mut suites = self.suites.iter().map(|(_, shared)| shared);
        reaches(&self.own) || suites.any(|by| reaches(&by.suite) && !by.parts.takes(own, &rules))
    }
}

/// The rules that decide whose `path` is, relative to the checkout's top, for a project in the
/// folder `prefix`. A rule names paths below the project's own folder.
pub(crate) fn deciding(
    (compiled, prefix): (&Compiled, &Path),
    path: &Path,
    tracking: Tracking,
) -> Vec<usize> {
    let own = path.strip_prefix(prefix).ok();
    let own = own.and_then(fastgate_base::path::slashes);
    own.map_or_else(Vec::new, |own| deciding_rules(compiled, &own, tracking))
}

fn of_boundary(model: &Model, rule: usize) -> bool {
    matches!(model.rules[rule].origin, RuleOrigin::Boundary { .. })
}

impl Shared {
    fn new(model: &Model, suite: &Suite) -> Result<Self, Unkeyable> {
        let globs = [&suite.reads[..], &suite.listed].concat();
        Ok(Self {
            suite: Leading::new(model, suite.rules.clone(), &globs)?,
            parts: Leading::new(model, suite.held_rules.clone(), &suite.held)?,
        })
    }
}

impl Leading {
    fn new(model: &Model, rules: BTreeSet<usize>, globs: &[Pattern]) -> Result<Self, Unkeyable> {
        let of = |boundary: bool| {
            let rules = rules
                .iter()
                .filter(|rule| of_boundary(model, **rule) == boundary);
            let paths = rules.flat_map(|rule| model.rules[*rule].paths.clone());
            GlobScope::new(&paths.collect::<Vec<_>>())
        };
        Ok(Self {
            boundaries: of(true)?,
            explicit: of(false)?,
            globs: GlobScope::new(globs)?,
            rules,
        })
    }

    fn nothing(&self) -> bool {
        self.rules.is_empty() && self.globs.is_empty()
    }

    fn takes(&self, own: &Path, rules: &[usize]) -> bool {
        rules.iter().any(|rule| self.rules.contains(rule)) || self.globs.includes(own)
    }

    fn may_hold(&self, own: &Path) -> bool {
        let mut all = [&self.boundaries, &self.explicit, &self.globs].into_iter();
        all.any(|globs| globs.can_contain(own) || globs.includes(own))
    }

    /// `rules` decide whose `own` is, and `boundary` says that one of them is a boundary.
    fn reaches(&self, own: &Path, (rules, boundary): (&[usize], bool)) -> bool {
        self.takes(own, rules)
            || self.globs.can_contain(own)
            || self.boundaries.can_contain(own)
            || !boundary && self.explicit.can_contain(own)
    }
}
