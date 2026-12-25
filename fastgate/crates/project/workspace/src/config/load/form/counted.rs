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
use std::collections::BTreeSet;

/// The sections that decide nothing about a single check: what the gate asks for, what is printed,
/// and what this version of fastgate is told about the project.
const NEVER: [&str; 7] = [
    "general",
    "gate",
    "merge",
    "vulnerabilities",
    "warnings",
    "log",
    "retention",
];

/// Settings that can stop a check or slow it down, and never make it pass.
const LIMITS: [&str; 5] = ["budget", "timeout", "parallel", "fail-fast", "description"];
/// The same of a block of a recipe.
const BLOCK_LIMITS: [&str; 2] = ["limit", "description"];

/// The sections whose entries each count for the checks that name them.
const NAMED: [&str; 5] = ["target", "boundary", "recipe", "resource", "skip"];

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

impl Loaded {
    /// The settings that a pass of `target` counts beside those that its command line and its build
    /// show, as one text. `None` for a project whose files count by their content.
    pub fn counted(&self, target: &str) -> Option<String> {
        self.sources.as_ref()?;
        let def = &self.project.target.get(target)?.value;
        let whole = self.counted.get_or_init(|| whole(self));
        let mut all = whole.clone();
        let own = language(def.runner);
        for section in LANGUAGES.iter().filter(|name| Some(**name) != own) {
            all.remove(*section);
        }
        let mut boundaries: BTreeSet<_> = lanes(&self.project, target).into_iter().collect();
        let others = beside(&self.project, &self.compiled, target).into_keys();
        boundaries.extend(others.map(str::to_owned));
        let named = [
            ("target", BTreeSet::from([target.to_owned()])),
            ("boundary", boundaries),
            ("recipe", self.blocks_of(def)),
            ("resource", def.resources.iter().flatten().map(text).collect()),
        ];
        for (section, names) in named {
            if let Some(Value::Object(entries)) = all.get_mut(section) {
                entries.retain(|name, _| names.contains(name));
            }
        }
        if let Some(Value::Array(skips)) = all.get_mut("skip") {
            let of = |skip: &Value| skip.get("target")?.as_str().map(str::to_owned);
            let other = |skip: &Value| of(skip).is_some_and(|of| of != target);
            skips.retain(|skip| !other(skip));
        }
        Some(serde_json::to_string(&all).expect("a map of values is a text"))
    }

    /// The files that say which files a pass of `target` counts, each as its values name it.
    /// `None` stands for a variable or a flag.
    pub fn declaring(&self, target: &str) -> Option<BTreeSet<Option<&std::path::Path>>> {
        self.sources.as_ref()?;
        let project = &self.project;
        let mut found: Vec<&Source> = Vec::new();
        if let Some(at) = project.target.get(target) {
            found.push(&at.source);
            let def = &at.value;
            let texts = def.boundary.iter().chain(&def.reads).chain(&def.rewrites);
            found.extend(texts.map(|at| &at.source));
            for block in self.blocks_of(def) {
                let Some(at) = project.recipe.get(&block) else {
                    continue;
                };
                found.push(&at.source);
                let texts = at.value.reads.iter().chain(&at.value.writes);
                found.extend(texts.map(|at| &at.source));
            }
        }
        let own = lanes(project, target);
        let own = own.iter().map(String::as_str);
        for name in own.chain(beside(project, &self.compiled, target).into_keys()) {
            let Some(at) = project.boundary.get(name) else {
                continue;
            };
            found.push(&at.source);
            let def = &at.value;
            let texts = def.paths.iter().chain(&def.uses);
            let texts = texts.chain(&def.ignore).chain(&def.include);
            found.extend(texts.map(|at| &at.source));
        }
        found.extend(project.cache.data_names.values().map(|at| &at.source));
        let known = found.into_iter().filter(|source| **source != Source::Default);
        Some(known.map(Source::file).collect())
    }

    /// The blocks that a check names, with every block that one of them waits for.
    fn blocks_of(&self, def: &TargetDef) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut open: Vec<&str> = def.recipes.iter().map(|at| at.value.as_str()).collect();
        while let Some(name) = open.pop() {
            if !found.insert(name.to_owned()) {
                continue;
            }
            let block = self.project.recipe.get(name);
            let more = block.iter().flat_map(|at| &at.value.depends_on);
            open.extend(more.map(|at| at.value.as_str()));
        }
        found
    }
}

fn text(at: &Sourced<String>) -> String {
    at.value.clone()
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
        let limits: &[&str] = match section.as_str() {
            "recipe" => &BLOCK_LIMITS,
            _ => &LIMITS,
        };
        if !NAMED.contains(&section.as_str()) {
            entries.retain(|key, _| !limits.contains(&key.as_str()));
            continue;
        }
        for entry in entries.values_mut().filter_map(Value::as_object_mut) {
            entry.retain(|key, _| !limits.contains(&key.as_str()));
        }
    }
    all
}
