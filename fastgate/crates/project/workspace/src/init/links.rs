//! Which folder belongs to which target, and which targets a folder's change reaches.

use super::tree::{Tree, resolve, within};
use super::{Target, text};
use crate::config::de::Sourced;
use std::collections::BTreeSet;

/// One manifest and what it names of the same repository.
pub(super) struct Project {
    pub(super) family: &'static str,
    pub(super) at: String,
    pub(super) name: Option<String>,
    /// The names it depends on. One that no other manifest here carries is an outside package.
    pub(super) names: BTreeSet<String>,
    /// The paths it depends on, as written.
    pub(super) paths: Vec<String>,
}

impl Project {
    fn needs(&self, other: &Self) -> bool {
        let named = other.name.iter().any(|name| self.names.contains(name));
        let leads = |path: &String| resolve(&self.at, path).as_ref() == Some(&other.at);
        self.family == other.family
            && self.at != other.at
            && (named || self.paths.iter().any(leads))
    }
}

/// Gives each target in a folder of its own that folder, so an edit there runs it and not every
/// target. A target whose folder holds another target gets none, neither does one whose folder
/// holds sources of a target above it, and neither does a target at the root: an edit to a file
/// that nobody owns runs everything.
pub(super) fn own(targets: &mut [Target], projects: &[Project], tree: &Tree<'_>) {
    let shared = |i: &usize| {
        let (target, at) = (&targets[*i], targets[*i].at());
        let mut others = targets.iter().enumerate().filter(|(j, _)| i != j);
        targets.len() == 1
            || at.is_empty()
            || at.contains(['*', '?', '[', ']', '{', '}', '!', '\\'])
            || others.any(|(_, one)| within(one.at(), at) || reads(one, target, projects, tree))
    };
    let alone: Vec<_> = (0..targets.len()).filter(|i| !shared(i)).collect();
    for i in alone {
        let glob = text(format!("{}/**", targets[i].at()));
        let readers = readers(&targets[i], targets, projects);
        targets[i].config.owns = Some(Sourced::default_value(vec![glob]));
        targets[i].config.reaches = readers.into_iter().map(text).collect();
    }
}

/// Whether a target in a folder above `target` can read the sources in its folder. Go and Cargo stop
/// at a module or a workspace of its own. The other tools look everywhere below them.
fn reads(above: &Target, target: &Target, projects: &[Project], tree: &Tree<'_>) -> bool {
    let at = target.at();
    let sources = match above.family {
        "rust" if target.family == "rust" => return false,
        "go" => "go",
        "rust" => "rs",
        "python" => "py",
        "js" => "js ts jsx tsx mjs cjs mts cts vue svelte",
        "cmake" => "c cc cpp cxx h hh hpp cmake",
        _ => "cs fs vb",
    };
    let module = |one: &Project, file: &str| {
        one.family == "go" && within(&one.at, at) && within(file, &one.at)
    };
    let inner = |file: &str| above.family == "go" && projects.iter().any(|one| module(one, file));
    let source = |file: &str| {
        let end = file.rsplit_once('.');
        end.is_some_and(|(_, end)| sources.split(' ').any(|one| one == end)) && !inner(file)
    };
    within(at, above.at()) && tree.under(at).any(source)
}

/// The targets that run a project which needs something in `target`'s folder, directly or through
/// other projects, also through those that have no target.
fn readers(target: &Target, targets: &[Target], projects: &[Project]) -> BTreeSet<String> {
    let inside = |one: &&Project| one.family == target.family && within(&one.at, target.at());
    let mut next: Vec<&Project> = projects.iter().filter(inside).collect();
    let mut seen: BTreeSet<&str> = next.iter().map(|one| one.at.as_str()).collect();
    let mut names = BTreeSet::new();
    while let Some(project) = next.pop() {
        let runs = |one: &&Target| one.family == project.family && within(&project.at, one.at());
        let nearest = targets.iter().filter(runs).max_by_key(|one| one.at().len());
        names.extend(nearest.map(|one| one.name.clone()));
        let needing = projects.iter().filter(|other| other.needs(project));
        next.extend(needing.filter(|other| seen.insert(&other.at)));
    }
    names.remove(&target.name);
    names
}
