//! What of the config a pass counts, for a project with the form of `.fastgate/`: the settings that
//! a check uses, by their final value and not by their file. A setting counts for every check until
//! this file says who uses it, so one that somebody forgets here costs a run and gives no wrong
//! pass.

use super::super::Loaded;
use crate::boundary::{beside, lanes};
use crate::config::de::Sourced;
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::tree::source::Source;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The sections that decide nothing about a single check: what the gate asks for, what is printed,
/// and what this version of fastgate is told about the project. What a recipe made counts by its
/// content, and never how it was made.
const NEVER: [&str; 8] = [
    "general",
    "gate",
    "merge",
    "vulnerabilities",
    "warnings",
    "log",
    "retention",
    "recipe",
];

/// Settings that can stop a check, slow it down, put it behind another one or make it run again,
/// and never make it pass.
const LIMITS: [&str; 8] = [
    "budget",
    "timeout",
    "parallel",
    "fail-fast",
    "after",
    "reuse",
    "description",
    "selection",
];

/// The sections whose entries each count for the checks that name them.
const NAMED: [&str; 4] = ["target", "boundary", "resource", "skip"];

/// The section of the language whose tool runs.
const fn language(runner: Runner) -> Option<&'static str> {
    match runner {
        Runner::Rust | Runner::Clippy | Runner::Rustfmt => Some("rust"),
        Runner::Go => Some("go"),
        Runner::Pytest | Runner::Ruff | Runner::Mypy | Runner::Ty => Some("python"),
        Runner::Vitest
        | Runner::Jest
        | Runner::Bun
        | Runner::Oxlint
        | Runner::Oxfmt
        | Runner::Tsc
        | Runner::BunCheck => Some("typescript"),
        Runner::Cmake | Runner::Dotnet | Runner::Unity | Runner::Command | Runner::Parts => None,
    }
}

const LANGUAGES: [&str; 4] = ["rust", "go", "python", "typescript"];

/// What of the config one check uses: itself and each part that it runs.
#[derive(Default)]
pub(super) struct Used<'a> {
    pub(super) targets: BTreeMap<&'a str, &'a Sourced<TargetDef>>,
    pub(super) boundaries: BTreeSet<String>,
    pub(super) blocks: BTreeSet<String>,
    pub(super) services: BTreeSet<String>,
}

impl Loaded {
    /// The settings that a pass of `target` counts beside those that its command line and its build
    /// show, as one text. `None` for a project whose files count by their content.
    pub fn counted(&self, target: &str) -> Option<String> {
        self.sources.as_ref()?;
        let used = self.used(target)?;
        let own: BTreeSet<_> = (used.targets.values())
            .filter_map(|at| language(at.value.runner))
            .collect();
        let of_other = |section: &str| LANGUAGES.contains(&section) && !own.contains(section);
        let is_target = |skip: &&Value| {
            let of = skip.get("target").and_then(Value::as_str);
            of.is_none_or(|name| used.targets.contains_key(name))
        };
        // Only what the check uses is copied, because a run asks this for every check.
        let whole = self.counted.get_or_init(|| whole(self)).iter();
        let whole = whole.filter(|(section, _)| !of_other(section));
        let all = whole.map(|(section, value)| {
            let part = match (section.as_str(), value) {
                ("target", Value::Object(all)) => pick(all, used.targets.keys()),
                ("boundary", Value::Object(all)) => pick(all, &used.boundaries),
                ("resource", Value::Object(all)) => pick(all, &used.services),
                ("skip", Value::Array(all)) => all.iter().filter(is_target).cloned().collect(),
                _ => value.clone(),
            };
            (section.clone(), part)
        });
        let mut all: Map<String, Value> = all.collect();
        if self.config.checks.contains_key(target) {
            // A check that reads what one of these makes has no result, so no pass of it may stand.
            let recipes = self.project.recipe.iter();
            let beside = recipes.filter(|(name, _)| !used.blocks.contains(*name));
            let writes = beside.map(|(name, at)| {
                let writes = at.value.writes.iter().map(|glob| glob.value.as_str());
                (name.clone(), writes.collect())
            });
            all.insert("recipes-beside".to_owned(), Value::Object(writes.collect()));
        }
        Some(serde_json::to_string(&all).expect("a map of values is a text"))
    }

    /// The files that say which files a pass of `target` counts, each as its values name it.
    /// `None` stands for a variable or a flag.
    pub fn declaring(&self, target: &str) -> Option<BTreeSet<Option<&std::path::Path>>> {
        self.sources.as_ref()?;
        let project = &self.project;
        let used = self.used(target).unwrap_or_default();
        let mut found: Vec<&Source> = Vec::new();
        for at in used.targets.values() {
            let def = &at.value;
            found.push(&at.source);
            let texts = def.boundary.iter().chain(&def.reads).chain(&def.rewrites);
            found.extend(texts.map(|at| &at.source));
        }
        for at in used
            .blocks
            .iter()
            .filter_map(|name| project.recipe.get(name))
        {
            found.push(&at.source);
            let texts = at.value.reads.iter().flatten().chain(&at.value.writes);
            found.extend(texts.map(|at| &at.source));
        }
        for at in used
            .services
            .iter()
            .filter_map(|name| project.resource.get(name))
        {
            found.push(&at.source);
            found.extend(at.value.inputs.iter().map(|at| &at.source));
            if let Some(service) = &at.value.service {
                let texts = service.writes.iter().chain(&service.depends_on);
                found.extend(texts.map(|at| &at.source));
            }
        }
        let boundaries = used.boundaries.iter();
        for at in boundaries.filter_map(|name| project.boundary.get(name)) {
            let def = &at.value;
            found.push(&at.source);
            let texts = def.paths.iter().chain(&def.uses);
            let texts = texts.chain(&def.ignore).chain(&def.include);
            found.extend(texts.map(|at| &at.source));
        }
        found.extend(project.cache.data_names.values().map(|at| &at.source));
        let known = found
            .into_iter()
            .filter(|source| **source != Source::Default);
        Some(known.map(Source::file).collect())
    }

    /// Everything of the config that `target` uses, or `None` when there is no such check.
    pub(super) fn used(&self, target: &str) -> Option<Used<'_>> {
        let project = &self.project;
        let mut used = Used::default();
        let mut open: Vec<&str> = vec![project.target.get_key_value(target)?.0];
        while let Some(name) = open.pop() {
            let Some(at) = project.target.get(name) else {
                continue;
            };
            if used.targets.insert(name, at).is_some() {
                continue;
            }
            let def = &at.value;
            let parts = def.parts.iter().flat_map(|parts| &parts.value);
            open.extend(parts.map(|part| part.value.as_str()));
            used.boundaries.extend(lanes(project, name));
            let others = beside(project, &self.compiled, name).into_keys();
            used.boundaries.extend(others.map(str::to_owned));
            used.blocks.extend(self.blocks_of(def));
            used.services.extend(self.services_of(def));
        }
        Some(used)
    }

    /// The services that a check names, with every service that one of them needs.
    fn services_of(&self, def: &TargetDef) -> BTreeSet<String> {
        let named = def.resources.iter().flatten();
        reached(named.map(|at| at.value.as_str()), |name| {
            let service = self.project.resource.get(name);
            let service = service.and_then(|at| at.value.service.as_ref());
            let needs = service.into_iter().flat_map(|service| &service.depends_on);
            needs.map(|at| at.value.as_str()).collect()
        })
    }

    /// The blocks that a check names, with every block that one of them waits for.
    fn blocks_of(&self, def: &TargetDef) -> BTreeSet<String> {
        reached(def.recipes.iter().map(|at| at.value.as_str()), |name| {
            let block = self.project.recipe.get(name);
            let waits = block.into_iter().flat_map(|at| &at.value.depends_on);
            waits.map(|at| at.value.as_str()).collect()
        })
    }
}

/// The entries with these names.
fn pick<T: AsRef<str>>(all: &Map<String, Value>, names: impl IntoIterator<Item = T>) -> Value {
    let named = names.into_iter();
    let named = named.filter_map(|name| all.get_key_value(name.as_ref()));
    let named = named.map(|(name, value)| (name.clone(), value.clone()));
    Value::Object(named.collect())
}

/// The names in `first` and all that `next` leads to from them.
fn reached<'a>(
    first: impl Iterator<Item = &'a str>,
    next: impl Fn(&str) -> Vec<&'a str>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut open: Vec<&str> = first.collect();
    while let Some(name) = open.pop() {
        if found.insert(name.to_owned()) {
            open.extend(next(name));
        }
    }
    found
}

/// The whole project without what never counts.
fn whole(loaded: &Loaded) -> Map<String, Value> {
    let Ok(Value::Object(mut all)) = serde_json::to_value(&loaded.project) else {
        unreachable!("a project is a table");
    };
    all.retain(|section, _| !NEVER.contains(&section.as_str()));
    for (section, value) in &mut all {
        let Value::Object(entries) = value else {
            continue;
        };
        if !NAMED.contains(&section.as_str()) {
            entries.retain(|key, _| !LIMITS.contains(&key.as_str()));
            continue;
        }
        for entry in entries.values_mut().filter_map(Value::as_object_mut) {
            entry.retain(|key, _| !LIMITS.contains(&key.as_str()));
        }
    }
    all
}
