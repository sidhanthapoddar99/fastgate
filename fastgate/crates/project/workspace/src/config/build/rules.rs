//! The boundaries of the selection model: their paths and their reverse dependency edges.

use super::names::check_name;
use super::resolve::location;
use crate::config::de::{Sourced, closest};
use crate::config::keys::project::ProjectFile;
use crate::select::matcher::PatternSet;
use crate::select::{Boundary, Model, Name, Pattern, Rule, Rung};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::config::BOUNDARY_BAD;
use std::collections::{BTreeMap, BTreeSet};

/// Each boundary reaches its own test targets and the boundaries that use it. Non-test units
/// follow the boundaries without entering the test plan themselves.
pub(super) fn boundaries(file: &ProjectFile, model: &mut Model, faults: &mut Vec<Diagnostic>) {
    if file.boundary.is_empty() {
        return;
    }
    let mut users = dependents(file, faults);
    add_targets(file, &mut users, faults);
    for (name, boundary) in &file.boundary {
        check_name(name, boundary, "boundary", faults);
        if let Some(list) = &boundary.value.resources {
            super::resources::references(file, list, faults);
        }
        if file.target.contains_key(name) {
            faults.push(
                boundary.diagnostic(&BOUNDARY_BAD, format!("a target is already named `{name}`")),
            );
        }
        if boundary.value.paths.is_empty() {
            faults.push(boundary.child_diagnostic(
                "paths",
                &BOUNDARY_BAD,
                "a boundary requires at least one path",
            ));
        }
        let source = location(boundary, faults);
        for (paths, taken_back) in ordered(&boundary.value.paths) {
            model.rules.push(Rule {
                boundary: name.clone(),
                paths: patterns(&paths, faults),
                except: patterns(&taken_back, faults),
                source: source.clone(),
            });
        }
        let reaches = users.remove(name).unwrap_or_default();
        let boundary = Boundary { reaches, source };
        model.boundaries.insert(name.clone(), boundary);
    }
}

type Globs = Vec<Sourced<String>>;

/// A list of paths in a gate setting. Empty lists need no matcher.
#[derive(Debug, Clone, Default)]
pub(super) struct Paths(Option<PatternSet>);

impl PartialEq for Paths {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_ref().map(PatternSet::patterns) == other.0.as_ref().map(PatternSet::patterns)
    }
}

impl Paths {
    pub(super) fn new(globs: &[Sourced<String>], what: &str, faults: &mut Vec<Diagnostic>) -> Self {
        if globs.is_empty() {
            return Self::default();
        }
        Self(PatternSet::new(&patterns(globs, faults), what, faults))
    }

    pub(super) fn matches(&self, path: &str) -> bool {
        self.0.as_ref().is_some_and(|set| set.is_match(path))
    }
}

/// A list where the last entry that matches a file decides, as lists without an order: each run of
/// plain globs with every `!` entry behind it. A file is in the list when it is in one of them.
fn ordered(entries: &[Sourced<String>]) -> Vec<(Globs, Globs)> {
    let taken = |entry: &Sourced<String>| {
        let glob = entry.value.strip_prefix('!')?;
        Some(Sourced {
            value: glob.to_owned(),
            ..entry.clone()
        })
    };
    let runs = entries.chunk_by(|a, b| taken(a).is_some() == taken(b).is_some());
    let mut at = 0;
    let mut lists = Vec::new();
    for run in runs {
        at += run.len();
        if run.first().and_then(taken).is_none() {
            lists.push((
                run.to_vec(),
                entries[at..].iter().filter_map(taken).collect(),
            ));
        }
    }
    lists
}

fn dependents(file: &ProjectFile, faults: &mut Vec<Diagnostic>) -> BTreeMap<String, Vec<Name>> {
    let mut users: BTreeMap<String, Vec<Name>> = BTreeMap::new();
    for (name, boundary) in &file.boundary {
        let mut seen = BTreeSet::new();
        for used in &boundary.value.uses {
            if !file.boundary.contains_key(&used.value) {
                let near = closest(&used.value, file.boundary.keys().map(String::as_str));
                let near = near.map(|near| format!("; did you mean `{near}`?"));
                let why = format!(
                    "no boundary is called `{}`{}",
                    used.value,
                    near.unwrap_or_default()
                );
                faults.push(used.diagnostic(&BOUNDARY_BAD, why));
            } else if !seen.insert(&used.value) {
                faults.push(used.diagnostic(
                    &BOUNDARY_BAD,
                    format!("duplicate dependency `{}`", used.value),
                ));
            } else {
                users.entry(used.value.clone()).or_default().push(Name {
                    name: name.clone(),
                    source: location(used, faults),
                });
            }
        }
    }
    check_cycles(file, faults);
    users
}

fn add_targets(
    file: &ProjectFile,
    users: &mut BTreeMap<String, Vec<Name>>,
    faults: &mut Vec<Diagnostic>,
) {
    for (name, target) in &file.target {
        let Some(owner) = target.value.boundary.as_ref() else {
            faults.push(target.child_diagnostic(
                "boundary",
                &BOUNDARY_BAD,
                "every target must name one boundary",
            ));
            continue;
        };
        if !file.boundary.contains_key(&owner.value) {
            faults.push(owner.diagnostic(
                &BOUNDARY_BAD,
                format!("no boundary is called `{}`", owner.value),
            ));
        } else if target.value.rung == Rung::Test {
            users.entry(owner.value.clone()).or_default().push(Name {
                name: name.clone(),
                source: location(owner, faults),
            });
        }
    }
}

fn check_cycles(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    if !faults.is_empty() {
        return;
    }
    let names = file.boundary.keys().map(String::as_str);
    let uses = |name: &str| file.boundary.get(name).map_or(&[][..], |at| &at.value.uses);
    if let Some((circle, at)) = super::circle::circle(names, uses) {
        let why = format!("these boundaries use each other in a circle: {circle}");
        faults.push(at.diagnostic(&BOUNDARY_BAD, why));
    }
}

pub(super) fn patterns(globs: &[Sourced<String>], faults: &mut Vec<Diagnostic>) -> Vec<Pattern> {
    globs
        .iter()
        .map(|g| Pattern {
            glob: g.value.clone(),
            source: location(g, faults),
        })
        .collect()
}
