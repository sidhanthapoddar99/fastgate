//! Explicit rules and the reverse dependency edges of project boundaries.

use super::names::check_name;
use super::resolve::location;
use crate::boundary::Filter;
use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, RuleDef};
use crate::select::model::{Group, Name};
use crate::select::{GroupEdges, Model, Pattern, Rule, RuleAction, RuleOrigin, Rung};
use fastgate_diag::codes::config::BOUNDARY_BAD;
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};

/// Each boundary reaches its own test targets and the boundaries that use it. Non-test units
/// follow the resulting groups without entering the test plan themselves.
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
        if file.target.contains_key(name) || file.group.contains_key(name) {
            faults.push(boundary.diagnostic(
                &BOUNDARY_BAD,
                format!("a target or group is already named `{name}`"),
            ));
        }
        if boundary.value.paths.is_empty() {
            faults.push(boundary.child_diagnostic(
                "paths",
                &BOUNDARY_BAD,
                "a boundary requires at least one path",
            ));
        }
        let source = location(boundary, faults);
        let (ignore, include) = Filter::globs(file, &boundary.value);
        for (paths, taken_back) in ordered(&boundary.value.paths) {
            model.rules.push(Rule {
                paths: patterns(&paths, faults),
                except: patterns(&taken_back, faults),
                action: RuleAction::Owner(name.clone()),
                origin: RuleOrigin::Boundary {
                    name: name.clone(),
                    ignore: ignore.clone(),
                    include: include.clone(),
                    docs: Filter::docs(file, &boundary.value),
                },
                source: source.clone(),
            });
        }
        let edges = GroupEdges::Reaches(users.remove(name).unwrap_or_default());
        model.groups.insert(
            name.clone(),
            Group {
                edges,
                source,
                description: None,
            },
        );
    }
}

type Globs = Vec<Sourced<String>>;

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
                faults.push(used.diagnostic(
                    &BOUNDARY_BAD,
                    format!("no boundary is called `{}`", used.value),
                ));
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
    check_cycles(file, &users, faults);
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

/// Remove dependency-free boundaries until none are left. A remaining edge leads to a cycle.
fn check_cycles(
    file: &ProjectFile,
    users: &BTreeMap<String, Vec<Name>>,
    faults: &mut Vec<Diagnostic>,
) {
    if !faults.is_empty() {
        return;
    }
    let mut counts: BTreeMap<_, _> = file
        .boundary
        .iter()
        .map(|(k, v)| (k.as_str(), v.value.uses.len()))
        .collect();
    let mut free: Vec<_> = counts
        .iter()
        .filter_map(|(&name, &n)| (n == 0).then_some(name))
        .collect();
    while let Some(name) = free.pop() {
        for user in users.get(name).into_iter().flatten() {
            let n = counts.get_mut(user.name.as_str()).expect("known boundary");
            *n -= 1;
            if *n == 0 {
                free.push(user.name.as_str());
            }
        }
    }
    if let Some((&name, _)) = counts.iter().find(|(_, n)| **n > 0) {
        let why = format!("the dependencies of `{name}` contain a cycle");
        faults.push(file.boundary[name].child_diagnostic("uses", &BOUNDARY_BAD, why));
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

/// The one action a rule takes: `owner = "<name>"` or `ignore = true`. `ignore = false` is an
/// error, not an absent key, because a rule that says what it does not do is a guess.
fn rule_action(rule: &Sourced<RuleDef>, faults: &mut Vec<Diagnostic>) -> Option<RuleAction> {
    let def = &rule.value;
    if let Some(ignore) = def.ignore.as_ref().filter(|i| !i.value) {
        faults.push(ignore.diagnostic(
            &codes::config::BAD_VALUE,
            "can only be `true`; to give the paths an owner, set `owner` and leave `ignore` out",
        ));
        return None;
    }
    let why = match (&def.owner, &def.ignore) {
        (Some(owner), None) => return Some(RuleAction::Owner(owner.value.clone())),
        (None, Some(_)) => return Some(RuleAction::Ignore),
        (Some(_), Some(_)) => "the rule sets both `owner` and `ignore = true`; keep one",
        (None, None) => "the rule sets neither `owner` nor `ignore = true`",
    };
    faults.push(rule.diagnostic(&codes::config::RULE_ACTION, why));
    None
}

pub(super) fn explicit_rule(rule: &Sourced<RuleDef>, faults: &mut Vec<Diagnostic>) -> Option<Rule> {
    let def = &rule.value;
    if def.paths.is_empty() {
        faults.push(rule.diagnostic(
            &codes::config::BAD_VALUE,
            "`paths` is empty; a rule needs at least one glob",
        ));
    }
    let action = rule_action(rule, faults)?;
    Some(Rule {
        paths: patterns(&def.paths, faults),
        except: patterns(&def.except, faults),
        action,
        origin: RuleOrigin::Explicit,
        source: location(rule, faults),
    })
}
