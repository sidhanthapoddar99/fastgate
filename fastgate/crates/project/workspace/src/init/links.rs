//! Which folder belongs to which part, and which parts a folder's change reaches.

use super::Part;
use super::tree::{Tree, resolve, within};
use crate::config::form::keys::words::Language;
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

/// The manifests that can need each other.
pub(super) const fn family(language: Language) -> &'static str {
    match language {
        Language::Rust => "rust",
        Language::Python => "python",
        Language::TypeScript | Language::JavaScript => "js",
        Language::Go => "go",
        Language::C => "cmake",
        Language::CSharp => "dotnet",
    }
}

/// The files of one part, and the other parts whose files it needs.
#[derive(Debug)]
pub(super) struct Lane {
    pub(super) paths: BTreeSet<String>,
    pub(super) uses: BTreeSet<String>,
}

impl Lane {
    /// Whether all files of the part are in its own folder.
    pub(super) fn is_alone(&self, part: &Part) -> bool {
        self.paths.iter().all(|path| within(path, part.at()))
    }
}

/// One lane for each part, in their order. A project that only others need goes into the paths of
/// each of them. Two parts that need each other share their paths, because `uses` has no cycle.
pub(super) fn lanes(parts: &[Part], projects: &[Project], tree: &Tree<'_>) -> Vec<Lane> {
    let users: Vec<_> = parts
        .iter()
        .map(|part| readers(part, parts, projects))
        .collect();
    let own: Vec<_> = parts.iter().map(|part| owned(part, parts, tree)).collect();
    let lane = |(i, part): (usize, &Part)| {
        let mut lane = Lane {
            paths: own[i].clone(),
            uses: BTreeSet::new(),
        };
        for (j, used) in users.iter().enumerate() {
            if !used.contains(&part.name) {
                continue;
            }
            if users[i].contains(&parts[j].name) {
                lane.paths.extend(own[j].iter().cloned());
            } else {
                lane.uses.insert(parts[j].name.clone());
            }
        }
        lane
    };
    parts.iter().enumerate().map(lane).collect()
}

/// A root project owns root files and source folders not owned by a nested
/// project. Nested workspaces get separate paths even with a module at root.
fn owned(part: &Part, parts: &[Part], tree: &Tree<'_>) -> BTreeSet<String> {
    let at = part.at();
    let children: Vec<_> = parts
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
        if reads(part, nested, tree) {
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

/// The parts that run a project which needs something in `part`'s folder, directly or through
/// other projects, also through those that have no part.
fn readers(part: &Part, parts: &[Part], projects: &[Project]) -> BTreeSet<String> {
    let inside = |one: &&Project| {
        one.family == family(part.language)
            && within(&one.at, part.at())
            && !parts.iter().any(|other| {
                family(other.language) == family(part.language)
                    && other.at().len() > part.at().len()
                    && within(&one.at, other.at())
            })
    };
    let mut next: Vec<&Project> = projects.iter().filter(inside).collect();
    let mut seen: BTreeSet<&str> = next.iter().map(|one| one.at.as_str()).collect();
    let mut names = BTreeSet::new();
    while let Some(project) = next.pop() {
        let runs =
            |one: &&Part| family(one.language) == project.family && within(&project.at, one.at());
        let nearest = parts.iter().filter(runs).max_by_key(|one| one.at().len());
        names.extend(nearest.map(|one| one.name.clone()));
        let needing = projects.iter().filter(|other| other.needs(project));
        next.extend(needing.filter(|other| seen.insert(&other.at)));
    }
    names.remove(&part.name);
    names
}

/// Whether a part in a folder above `part` can read the sources in its folder. Go and Cargo stop
/// at a module or a workspace of its own. The other tools look everywhere below them.
fn reads(above: &Part, part: &Part, tree: &Tree<'_>) -> bool {
    let at = part.at();
    let sources = match family(above.language) {
        "rust" if family(part.language) == "rust" => return false,
        "go" => "go",
        "rust" => "rs",
        "python" => "py",
        "js" => "js ts jsx tsx mjs cjs mts cts vue svelte",
        "cmake" => "c cc cpp cxx h hh hpp cmake",
        _ => "cs fs vb",
    };
    let inner = |file: &str| {
        family(above.language) == "go"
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
