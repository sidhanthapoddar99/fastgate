//! A validated model: every glob compiled and every name checked, ready to select from.
//!
//! [`Compiled::new`] is the one way to get one, so selection never meets a dangling name or a glob
//! that was never compiled.

mod database;
mod shape;

use crate::boundary::Tracking;
use crate::select::leads::Leads;
use crate::select::matcher::{PatternSet, RuleMatcher};
use crate::select::model::{DEFAULT_SET, GroupEdges, Model, Name, RuleAction, RuleOrigin};
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

/// A model whose globs compiled and whose names all refer to something.
#[derive(Debug, Clone)]
pub struct Compiled {
    data: Arc<CompiledModel>,
}

#[derive(Debug)]
struct CompiledModel {
    model: Arc<Model>,
    rules: RuleMatcher,
    filters: BTreeMap<usize, crate::boundary::Filter>,
    /// Each target's `reads`, for the targets that have any.
    reads: BTreeMap<String, PatternSet>,
    /// Each test database that a target names, by name, with the targets that name it.
    databases: BTreeMap<String, (database::Matcher, Vec<String>)>,
    ignore_untracked: PatternSet,
    /// Worked out when first asked.
    leads: OnceLock<Leads>,
}

impl Compiled {
    /// Validates the model. Every fault is returned, not only the first, so one `check` run shows
    /// all of them.
    pub fn new(model: impl Into<Arc<Model>>) -> Result<Self, Vec<Diagnostic>> {
        let model = model.into();
        let mut faults = Vec::new();
        check_names(&model, &mut faults);
        check_selects(&model, &mut faults);
        check_covers(&model, &mut faults);
        shape::check(&model, &mut faults);
        let rules = RuleMatcher::new(&model.rules, &mut faults);
        let mut filters = BTreeMap::new();
        for (i, rule) in model.rules.iter().enumerate() {
            if let crate::select::RuleOrigin::Boundary {
                ignore,
                include,
                docs,
                ..
            } = &rule.origin
            {
                match crate::boundary::Filter::from_globs(ignore, include, *docs) {
                    Ok(mut filter) => {
                        filter.fastignore = model.fastignore.clone();
                        filters.insert(i, filter);
                    }
                    Err(why) => faults.push(
                        Diagnostic::error(&codes::config::BOUNDARY_BAD, why)
                            .at(rule.source.clone()),
                    ),
                }
            }
        }
        let mut reads = BTreeMap::new();
        let databases = database::matchers(&model);
        for (name, target) in &model.targets {
            let what = format!("the `reads` of target `{name}`");
            let parts = model.parts.get(name).into_iter().flatten();
            let parts = parts.filter_map(|part| model.targets.get(part));
            let inputs = target.inputs().chain(parts.flat_map(|part| part.inputs()));
            let inputs: Vec<_> = inputs.cloned().collect();
            if let Some(set) = PatternSet::new(&inputs, &what, &mut faults)
                && !set.is_empty()
            {
                reads.insert(name.clone(), set);
            }
        }
        let ignore_untracked = PatternSet::new(
            &model.ignore_untracked,
            "`selection.ignore-untracked`",
            &mut faults,
        );
        match (rules, ignore_untracked) {
            (Some(rules), Some(ignore_untracked)) if faults.is_empty() => Ok(Self {
                data: Arc::new(CompiledModel {
                    model,
                    rules,
                    filters,
                    reads,
                    databases,
                    ignore_untracked,
                    leads: OnceLock::new(),
                }),
            }),
            _ => Err(faults),
        }
    }

    pub fn model(&self) -> &Model {
        &self.data.model
    }

    pub(super) fn ignores(&self, rule: usize, path: &str, tracking: Tracking) -> bool {
        self.data.filters.get(&rule).map_or_else(
            || self.model().fastignore.skips(path.as_ref(), false),
            |filter| filter.ignored(path, tracking),
        )
    }

    pub fn rules(&self) -> &RuleMatcher {
        &self.data.rules
    }

    /// What leads from a change to each target.
    pub fn leads(&self) -> &Leads {
        self.data.leads.get_or_init(|| Leads::of(self.model()))
    }

    /// The boundaries whose files count for `target`, because a rule leads from there to it, or to
    /// a `parts` target that runs it and to none of its parts.
    pub fn boundaries(&self, target: &str) -> BTreeSet<&str> {
        let suites = self.leads().suites().iter();
        let suites = suites
            .filter(|suite| suite.runs(target))
            .map(|suite| &suite.rules);
        let rules = suites.chain(self.leads().to(target).map(|led| &led.rules));
        let origin = |rule: &usize| match &self.model().rules[*rule].origin {
            RuleOrigin::Boundary { name, .. } => Some(name.as_str()),
            _ => None,
        };
        rules.flatten().filter_map(origin).collect()
    }

    /// The targets whose `reads` or `rewrites`, or those of a part they run, match the path or name
    /// a folder above it, each with the glob that covers it.
    pub fn readers<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a crate::select::model::Pattern)> + 'a {
        self.data
            .reads
            .iter()
            .filter_map(move |(name, set)| set.first_covering(path).map(|p| (name.as_str(), p)))
    }

    /// The targets whose test database the path builds or serves, each with the database's name
    /// and the input or command word that matched.
    pub fn database_readers<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a crate::select::model::Pattern)> + 'a {
        self.data
            .databases
            .iter()
            .flat_map(move |(name, (matcher, targets))| {
                let hit = matcher.first_match(path);
                let targets = hit.map_or(&[][..], |_| targets.as_slice());
                targets
                    .iter()
                    .filter_map(move |target| Some((target.as_str(), name.as_str(), hit?)))
            })
    }

    /// The input or command word of the target's test database that matches the path, when the
    /// target names a database and one does.
    pub fn database_read(
        &self,
        target: &str,
        path: &str,
    ) -> Option<&crate::select::model::Pattern> {
        let name = self.data.model.targets.get(target)?.database.as_ref()?;
        self.data.databases.get(name)?.0.first_match(path)
    }

    /// Every target `reads` glob or `rewrites` file that matches the path: the target and the
    /// index in its [`inputs`](crate::select::model::Target::inputs).
    pub fn read_hits<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, usize)> + 'a {
        self.data.reads.iter().flat_map(move |(name, set)| {
            set.matching(path)
                .into_iter()
                .map(move |i| (name.as_str(), i))
        })
    }

    /// True when an untracked path never counts as changed.
    pub fn ignores_untracked(&self, path: &str) -> bool {
        self.data.ignore_untracked.is_match(path)
    }
}

/// Every fault in the model: bad globs, names that refer to nothing, clashing names and bad
/// `covered-by`. Empty when the model is valid. Overlapping boundaries are evaluated by
/// selection and by the tree check, because it depends on the paths that exist.
pub fn validate(model: &Model) -> Vec<Diagnostic> {
    Compiled::new(model.clone()).err().unwrap_or_default()
}

/// One name to check, and where it was written.
struct NameRef<'a> {
    name: &'a str,
    at: Location,
}

fn keyed(at: &Location, key: String) -> Location {
    at.clone().key(key)
}

/// Every name the model refers to, with its place.
fn name_refs(model: &Model) -> Vec<NameRef<'_>> {
    let mut refs = Vec::new();
    for rule in &model.rules {
        if let RuleAction::Owner(name) = &rule.action {
            refs.push(NameRef {
                name,
                at: rule.source.clone(),
            });
        }
    }
    let names = model
        .groups
        .values()
        .flat_map(|g| match &g.edges {
            GroupEdges::Reaches(n) | GroupEdges::Selects(n) => n.iter(),
        })
        .chain(model.targets.values().flat_map(|t| t.reaches.iter()))
        .chain(model.targets.values().flat_map(|t| t.follows.iter()));
    refs.extend(names.map(|n| NameRef {
        name: &n.name,
        at: n.source.clone(),
    }));
    refs
}

/// A `selects` list picks targets without following them, so a group in it adds nothing. Only an
/// empty group, a marker, may stand there; a group with work in it would lose that work.
fn check_selects(model: &Model, faults: &mut Vec<Diagnostic>) {
    for (name, group) in &model.groups {
        let GroupEdges::Selects(picked) = &group.edges else {
            continue;
        };
        for Name { name: g, source } in picked {
            let Some(inner) = model.groups.get(g) else {
                continue;
            };
            let (GroupEdges::Reaches(names) | GroupEdges::Selects(names)) = &inner.edges;
            if !names.is_empty() {
                faults.push(
                    Diagnostic::error(
                        &codes::select::GROUP_IN_SELECTS,
                        format!(
                            "`{name}` selects the group `{g}`, whose {} would be dropped",
                            names
                                .iter()
                                .map(|n| n.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    )
                    .at(source.clone()),
                );
            }
        }
    }
}

fn check_names(model: &Model, faults: &mut Vec<Diagnostic>) {
    for (name, group) in &model.groups {
        if model.targets.contains_key(name) {
            faults.push(
                Diagnostic::error(
                    &codes::select::NAME_CLASH,
                    format!("`{name}` is both a target and a group"),
                )
                .at(group.source.clone()),
            );
        }
    }
    if let Some(t) = model.targets.get(DEFAULT_SET) {
        faults.push(reserved(t.source.clone()));
    }
    if let Some(g) = model.groups.get(DEFAULT_SET) {
        faults.push(reserved(g.source.clone()));
    }
    for r in name_refs(model) {
        let known = r.name == DEFAULT_SET
            || model.targets.contains_key(r.name)
            || model.groups.contains_key(r.name);
        if !known {
            faults.push(
                Diagnostic::error(
                    &codes::select::UNKNOWN_NAME,
                    format!("`{}` is no target or group", r.name),
                )
                .at(r.at)
                .note(declared(model)),
            );
        }
    }
}

fn reserved(at: Location) -> Diagnostic {
    Diagnostic::error(
        &codes::select::NAME_CLASH,
        format!("`{DEFAULT_SET}` is reserved for every default target"),
    )
    .at(at)
}

fn declared(model: &Model) -> String {
    let names: Vec<&str> = model
        .targets
        .keys()
        .chain(model.groups.keys())
        .map(String::as_str)
        .collect();
    format!("declared: {DEFAULT_SET}, {}", names.join(", "))
}

/// Each `covered-by` names another target, and the covering relation has no loop.
fn check_covers(model: &Model, faults: &mut Vec<Diagnostic>) {
    for (name, target) in &model.targets {
        for Name { name: by, source } in &target.covered_by {
            let why = if by == name {
                Some(format!("`{name}` cannot be covered by itself"))
            } else if !model.targets.contains_key(by) {
                Some(format!(
                    "`{by}` is not a target, so it cannot cover `{name}`"
                ))
            } else {
                None
            };
            if let Some(why) = why {
                faults.push(Diagnostic::error(&codes::select::BAD_COVER, why).at(source.clone()));
            }
        }
    }
    if let Some(cycle) = cover_cycle(model) {
        let first = &model.targets[&cycle[0]];
        faults.push(
            Diagnostic::error(
                &codes::select::BAD_COVER,
                format!("`covered-by` loops: {}", cycle.join(" → ")),
            )
            .at(keyed(
                &first.source,
                format!("target.{}.covered-by", cycle[0]),
            )),
        );
    }
}

/// A loop in `covered-by`, as the names around it with the first repeated at the end.
fn cover_cycle(model: &Model) -> Option<Vec<String>> {
    let mut marks = BTreeMap::new();
    model
        .targets
        .keys()
        .find_map(|name| visit_cover(model, name, &mut marks, &mut Vec::new()))
}

/// Where the depth-first walk of `covered-by` stands with one name.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Open,
    Done,
}

/// Walks `covered-by` from `name`; a name met again while still open closes a loop.
fn visit_cover(
    model: &Model,
    name: &str,
    marks: &mut BTreeMap<String, Mark>,
    stack: &mut Vec<String>,
) -> Option<Vec<String>> {
    match marks.get(name) {
        Some(Mark::Done) => return None,
        Some(Mark::Open) => {
            let from = stack.iter().position(|n| n == name).unwrap_or(0);
            let mut cycle = stack[from..].to_vec();
            cycle.push(name.to_string());
            return Some(cycle);
        }
        None => {}
    }
    marks.insert(name.to_string(), Mark::Open);
    stack.push(name.to_string());
    let next = model.targets.get(name).map(|t| t.covered_by.as_slice());
    for by in next.unwrap_or_default().iter().map(|n| n.name.as_str()) {
        if by != name
            && let Some(c) = visit_cover(model, by, marks, stack)
        {
            return Some(c);
        }
    }
    stack.pop();
    marks.insert(name.to_string(), Mark::Done);
    None
}
