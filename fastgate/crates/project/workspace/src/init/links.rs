//! Which folder belongs to which target, and which targets a folder's change reaches.

use super::tree::{Tree, resolve, within};
use super::{Target, text};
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

#[derive(Debug)]
pub(super) struct Lane {
    pub name: String,
    pub paths: BTreeSet<String>,
    pub uses: BTreeSet<String>,
}

/// Keep a dependency-only project in the paths of every consumer. A cycle
/// between two tested projects uses overlap instead of cyclic dependencies.
pub(super) fn lanes(targets: &mut [Target], projects: &[Project], tree: &Tree<'_>) -> Vec<Lane> {
    let mut lanes: Vec<_> = targets
        .iter()
        .map(|target| Lane {
            name: format!("scope-{}", target.name),
            paths: owned(target, targets, tree),
            uses: BTreeSet::new(),
        })
        .collect();
    let users: Vec<_> = targets
        .iter()
        .map(|t| readers(t, targets, projects))
        .collect();
    for (i, target) in targets.iter_mut().enumerate() {
        target.config.boundary = Some(text(&lanes[i].name));
        for (j, used) in users.iter().enumerate() {
            if used.contains(&target.name) {
                if users[i].contains(&lanes[j].name["scope-".len()..]) {
                    let shared = lanes[j].paths.clone();
                    lanes[i].paths.extend(shared);
                } else {
                    let name = lanes[j].name.clone();
                    lanes[i].uses.insert(name);
                }
            }
        }
    }
    lanes
}

/// A root project owns root files and source folders not owned by a nested
/// project. Nested workspaces get separate paths even with a module at root.
fn owned(target: &Target, targets: &[Target], tree: &Tree<'_>) -> BTreeSet<String> {
    let at = target.at();
    let children: Vec<_> = targets
        .iter()
        .filter(|other| other.at() != at && within(other.at(), at))
        .collect();
    let prefix = if at.is_empty() {
        String::new()
    } else {
        format!("{at}/")
    };
    if children.is_empty() {
        return [format!("{prefix}**")].into();
    }
    let mut paths = BTreeSet::from([format!("{prefix}*")]);
    for nested in &children {
        if reads(target, nested, tree) {
            paths.insert(format!("{}/**", nested.at()));
        }
    }
    for file in tree.under(at) {
        if children.iter().any(|other| within(file, other.at())) {
            continue;
        }
        let Some((top, _)) = file.strip_prefix(&prefix).and_then(|f| f.split_once('/')) else {
            continue;
        };
        if !top.contains(['*', '?', '[', ']', '{', '}', '!', '\\']) {
            paths.insert(format!("{prefix}{top}/**"));
        }
    }
    paths
}

/// The targets that run a project which needs something in `target`'s folder, directly or through
/// other projects, also through those that have no target.
fn readers(target: &Target, targets: &[Target], projects: &[Project]) -> BTreeSet<String> {
    let inside = |one: &&Project| {
        one.family == target.family
            && within(&one.at, target.at())
            && !targets.iter().any(|other| {
                other.family == target.family
                    && other.at().len() > target.at().len()
                    && within(&one.at, other.at())
            })
    };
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

/// Whether a target in a folder above `target` can read the sources in its folder. Go and Cargo stop
/// at a module or a workspace of its own. The other tools look everywhere below them.
fn reads(above: &Target, target: &Target, tree: &Tree<'_>) -> bool {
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
    let inner = |file: &str| {
        above.family == "go"
            && tree
                .named("go.mod")
                .iter()
                .any(|f| within(super::folder(f), at) && within(file, super::folder(f)))
    };
    let source = |file: &str| {
        let end = file.rsplit_once('.');
        end.is_some_and(|(_, end)| sources.split(' ').any(|one| one == end)) && !inner(file)
    };
    within(at, above.at()) && tree.under(at).any(source)
}
