//! What one check does, said the same way for both forms, so that only a real difference shows.

use super::compare::Change;
use super::files::Tests;
use super::packages;
use crate::config::build::runs::Run;
use crate::config::de::Sourced;
use crate::config::form::facts::Facts as Tree;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::target::TargetDef;
use crate::config::load::Loaded;
use crate::config::migrate::form::databases::Databases;
use crate::config::migrate::form::old::Before;
use crate::config::migrate::form::plan::cover::folder;
use crate::config::migrate::form::plan::role::{Role, role};
use crate::config::{Config, RunKind};
use fastgate_base::secret::{MASK, is_secret_name};
use std::collections::{BTreeMap, BTreeSet};

/// The settings in which the old check and the new one differ.
pub(super) fn changes(
    (before, tree): (&Before, &Tree<'_>),
    old: &str,
    new: &Loaded,
    name: &str,
) -> Vec<Change> {
    let own = Some(&before.databases);
    let one = Facts::of((&before.project, &before.config, own), old, (before, tree));
    let other = Facts::of((&new.project, &new.config, None), name, (before, tree));
    let (Some(mut one), Some(mut other)) = (one, other) else {
        return Vec::new();
    };
    one.settle(&mut other, (before, tree));
    let mut out = Vec::new();
    for (what, old) in one.said {
        let new = other.said.remove(what).unwrap_or_default();
        if old != new {
            out.push(Change { what, old, new });
        }
    }
    out
}

/// The words for the tool without the packages, which one run may name for several checks.
pub(super) fn flags(def: &TargetDef) -> BTreeSet<String> {
    let words = def.args.iter().map(|word| word.value.clone());
    words
        .filter(|word| packages::named(word).is_none())
        .collect()
}

/// One of the two configs. Only the old one has databases.
type Side<'a> = (&'a ProjectFile, &'a Config, Option<&'a Databases>);

#[derive(Default)]
struct Facts {
    said: BTreeMap<&'static str, String>,
    env: BTreeMap<String, String>,
    /// Variables that come from the service of the tests, which only a run knows.
    served: BTreeSet<String>,
    tests: Tests,
    packages: BTreeSet<String>,
    /// Whether one run may do the work of several, as a tool does for several folders.
    shared: bool,
}

impl Facts {
    fn of(side: Side<'_>, name: &str, (before, tree): (&Before, &Tree<'_>)) -> Option<Self> {
        let (project, config, databases) = side;
        let def = &project.target.get(name)?.value;
        if let Some(parts) = &def.parts {
            // One check for each folder: together they do what the old one did.
            let parts = parts.value.iter();
            let parts = parts.filter_map(|part| Self::of(side, &part.value, (before, tree)));
            return parts.reduce(Self::and);
        }
        let mut facts = Self {
            packages: packages::of(def, tree),
            shared: matches!(role(def), Role::Check(_)),
            ..Self::default()
        };
        facts.put("tool", format!("{:?}", def.runner).to_lowercase());
        facts.put(
            "flags",
            flags(def).into_iter().collect::<Vec<_>>().join(" "),
        );
        // The packages say it for Cargo, wherever it starts.
        let root = def.root.as_ref().map_or("", |root| &root.value);
        let root = if facts.packages.is_empty() {
            folder(root)
        } else {
            String::new()
        };
        facts.put("root", root);
        if let Some(run) = config.runs.get(name) {
            facts.tests(def, before);
            facts.run(run);
            facts.recipes(config, (name, run));
        }
        let tables = databases.into_iter().flat_map(|all| all.exports(name));
        let services = def.resources.iter().flatten();
        let services = services.filter_map(|name| project.resource.get(&name.value));
        let exports = services.flat_map(|found| &found.value.service);
        let exports = exports.flat_map(|service| &service.export);
        facts.served = tables
            .cloned()
            .chain(exports.map(|name| name.value.clone()))
            .collect();
        Some(facts)
    }

    fn put(&mut self, what: &'static str, value: String) {
        self.said.insert(what, value);
    }

    /// Both together, where each says what only it does.
    fn and(mut self, other: Self) -> Self {
        for (what, value) in other.said {
            let own = self.said.entry(what).or_default();
            if !own.split(" | ").any(|part| part == value) {
                *own = format!("{own} | {value}");
            }
        }
        self.env.extend(other.env);
        self.tests.extend(other.tests);
        self.packages.extend(other.packages);
        self
    }

    /// The commands that run before it, under whatever names.
    fn recipes(&mut self, config: &Config, (name, run): (&str, &Run)) {
        let steps = run.needs.iter().filter_map(|name| config.steps.get(name));
        let steps = steps.map(|step| step.argv.join(" "));
        let blocks = config.recipes.needed([name]).into_iter();
        let blocks = blocks.filter_map(|name| config.recipes.blocks.get(name));
        // A brace of the text stands twice there, because one alone names a value.
        let plain = |words: &Vec<String>| words.join(" ").replace("{{", "{").replace("}}", "}");
        let blocks = blocks.flat_map(|block| block.run.iter().map(plain));
        let commands: BTreeSet<String> = steps.chain(blocks).collect();
        let commands: Vec<String> = commands.into_iter().collect();
        self.put("recipes", commands.join("\n"));
    }

    /// Which tests there are.
    fn tests(&mut self, def: &TargetDef, before: &Before) {
        self.tests = Tests::of(def, &before.paths);
        self.put("features", words(&def.features));
        let names = def.case_prefixes.iter();
        let names = names.flat_map(|names| names.value.clone());
        let filter = def.filter.iter().chain(&def.only);
        let filter = filter.map(|filter| filter.value.clone());
        self.put("only", names.chain(filter).collect::<Vec<_>>().join(" "));
        let ignored = def.run_ignored.map(|ignored| format!("{ignored:?}"));
        self.put("ignored", ignored.unwrap_or_default());
        let command = def.command.iter().flat_map(|command| &command.value);
        let command = command.cloned();
        self.put("run", command.collect::<Vec<_>>().join(" "));
    }

    fn run(&mut self, run: &Run) {
        self.put("wrap", run.wrap.join(" "));
        // A command without a list of tests is one case, so the shorter of its two limits ends it.
        let whole = matches!(run.kind, RunKind::Command { junit: false, .. });
        let limit = run.budget.filter(|case| whole && *case < run.timeout);
        self.put("limit", format!("{:?}", limit.unwrap_or(run.timeout)));
        let case = run.budget.filter(|_| !whole);
        let case = case.map(|limit| format!("{limit:?}"));
        self.put("case-limit", case.unwrap_or_default());
        self.put("parallel", run.kind.parallel().to_string());
        // A value may hold a secret, so one with such a name is only compared by its presence.
        let env = run.env.iter().chain(&run.resource_env);
        self.env = env
            .map(|(name, value)| {
                let value = if is_secret_name(name) { MASK } else { value };
                (name.clone(), value.to_owned())
            })
            .collect();
    }

    /// Takes out what only looks different, and says the rest.
    fn settle(&mut self, new: &mut Self, (before, tree): (&Before, &Tree<'_>)) {
        for name in std::mem::take(&mut self.served) {
            // The old table and the new service each fill it in when the tests run.
            let value = match new.env.get(&name) {
                Some(value) => value.clone(),
                None if new.served.contains(&name) => continue,
                None => "(from its database)".to_owned(),
            };
            self.env.insert(name, value);
        }
        for facts in [&mut *self, &mut *new] {
            let env = facts
                .env
                .iter()
                .map(|(name, value)| format!("{name}={value}"));
            let env = env.collect::<Vec<_>>().join("\n");
            facts.put("env", env);
        }
        let (old, own) = self.tests.said(&new.tests, (&before.paths, tree));
        self.put("files", old);
        new.put("files", own);
        if !(self.shared && self.packages.is_subset(&new.packages)) {
            for facts in [self, new] {
                let names: Vec<_> = facts.packages.iter().cloned().collect();
                facts.put("packages", names.join(" "));
            }
        }
    }
}

fn words(list: &[Sourced<String>]) -> String {
    let mut words: Vec<_> = list.iter().map(|word| word.value.clone()).collect();
    words.sort();
    words.join(" ")
}
