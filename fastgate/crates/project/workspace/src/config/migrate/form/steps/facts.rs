//! What one check does, said the same way for both forms, so that only a real difference shows.

use super::compare::Change;
use crate::config::Config;
use crate::config::RunKind;
use crate::config::build::runs::Run;
use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::target::TargetDef;
use crate::config::load::Loaded;
use crate::config::migrate::form::old::Before;
use crate::config::migrate::form::plan::cover::{Globs, folder, inside, joined};
use fastgate_base::secret::{MASK, is_secret_name};
use std::collections::{BTreeMap, BTreeSet};

/// The settings in which the old check and the new one differ.
pub(super) fn changes(before: &Before, old: &str, new: &Loaded, name: &str) -> Vec<Change> {
    let one = Facts::of(&before.project, &before.config, old);
    let other = Facts::of(&new.project, &new.config, name);
    let (Some(mut one), Some(mut other)) = (one, other) else {
        return Vec::new();
    };
    one.settle(&mut other, before);
    let mut out = Vec::new();
    for (what, old) in one.said {
        let new = other.said.remove(what).unwrap_or_default();
        if old != new {
            out.push(Change { what, old, new });
        }
    }
    out
}

struct Facts<'a> {
    def: &'a TargetDef,
    said: BTreeMap<&'static str, String>,
}

impl<'a> Facts<'a> {
    fn of(project: &'a ProjectFile, config: &Config, name: &str) -> Option<Self> {
        let def = &project.target.get(name)?.value;
        let mut facts = Self {
            def,
            said: BTreeMap::new(),
        };
        facts.put("tool", format!("{:?}", def.runner).to_lowercase());
        facts.put("flags", words(&def.args));
        facts.put(
            "root",
            folder(def.root.as_ref().map_or("", |root| &root.value)),
        );
        if let Some(run) = config.runs.get(name) {
            facts.tests();
            facts.run(run);
            facts.recipes(config, run);
        }
        Some(facts)
    }

    /// The commands that run before it, under whatever names.
    fn recipes(&mut self, config: &Config, run: &Run) {
        let steps = run.needs.iter().filter_map(|name| config.steps.get(name));
        let commands: BTreeSet<String> = steps.map(|step| step.argv.join(" ")).collect();
        let commands: Vec<String> = commands.into_iter().collect();
        self.put("recipes", commands.join("\n"));
    }

    fn put(&mut self, what: &'static str, value: String) {
        self.said.insert(what, value);
    }

    /// Which tests there are.
    fn tests(&mut self) {
        let def = self.def;
        self.put("packages", words(&def.packages));
        self.put("features", words(&def.features));
        let names = def
            .case_prefixes
            .iter()
            .flat_map(|names| names.value.clone());
        let filter = def.filter.iter().map(|filter| filter.value.clone());
        self.put("only", names.chain(filter).collect::<Vec<_>>().join(" "));
        let ignored = def.run_ignored.map(|ignored| format!("{ignored:?}"));
        self.put("ignored", ignored.unwrap_or_default());
        self.put("files", files(def).join(" "));
        let each = def.per_file.iter().map(|each| &each.value.command);
        let command = each
            .chain(&def.command)
            .flat_map(|words| words.value.clone());
        self.put("run", command.collect::<Vec<_>>().join(" "));
    }

    /// How they run.
    fn run(&mut self, run: &Run) {
        self.put("wrap", run.wrap.join(" "));
        // A command without a list of tests is one case, so the shorter of its two limits ends it.
        let whole = matches!(run.kind, RunKind::Command { junit: false, .. });
        let limit = run
            .budget
            .filter(|case| whole && *case < run.timeout)
            .unwrap_or(run.timeout);
        self.put("limit", format!("{limit:?}"));
        let case = run.budget.filter(|_| !whole);
        self.put(
            "case-limit",
            case.map(|limit| format!("{limit:?}")).unwrap_or_default(),
        );
        self.put("parallel", run.kind.parallel().to_string());
        // A value may hold a secret, so one with such a name is only compared by its presence.
        let env = run
            .env
            .iter()
            .chain(&run.resource_env)
            .map(|(name, value)| {
                let value = if is_secret_name(name) { MASK } else { value };
                format!("{name}={value}")
            });
        self.put("env", env.collect::<Vec<_>>().join("\n"));
    }

    /// Takes out what only looks different: a list of files written another way, and the package of
    /// a `Cargo.toml` that the old form named by its folder.
    fn settle(&mut self, new: &mut Self, before: &Before) {
        if self.said.get("files") != new.said.get("files") {
            let tests = |def| tests_of(&files(def), &before.paths);
            let (old, own) = (tests(self.def), tests(new.def));
            self.put("files", old);
            new.put("files", own);
        }
        // The old form named no package when it meant all of them, and the new one always names them.
        let none = self.said.get("packages").is_some_and(String::is_empty);
        if none && !new.def.packages.is_empty() {
            let has = |name: &String| {
                new.def
                    .packages
                    .iter()
                    .any(|package| package.value == *name)
            };
            let mut all = self.packages(before);
            all.retain(|name| !has(name));
            self.put("packages", "all".to_owned());
            let rest = if all.is_empty() {
                "all".to_owned()
            } else {
                format!("all but {}", all.join(" "))
            };
            new.put("packages", rest);
        }
    }

    /// The packages of the target's Cargo workspace, as the `Cargo.toml` files of the project say.
    fn packages(&self, before: &Before) -> Vec<String> {
        let manifest = self
            .def
            .manifest
            .as_ref()
            .map_or("Cargo.toml", |manifest| &manifest.value);
        let start = folder(manifest.rsplit_once('/').map_or("", |(folder, _)| folder));
        let read = |path: &str| -> Option<toml::Table> {
            std::fs::read_to_string(before.root.join(path))
                .ok()?
                .parse()
                .ok()
        };
        let main = read(manifest).unwrap_or_default();
        let workspace = main.get("workspace");
        let files = before.paths.iter().filter(|path| {
            let own = *path == manifest;
            own || (workspace.is_some() && path.ends_with("/Cargo.toml") && inside(path, &start))
        });
        let mut names: Vec<String> = files
            .filter_map(|path| {
                let table = read(path)?;
                // A folder with a workspace of its own is no part of this one.
                let part = path == manifest || !table.contains_key("workspace");
                let name = table.get("package")?.get("name")?.as_str()?.to_owned();
                part.then_some(name)
            })
            .collect();
        names.sort();
        names
    }
}

fn words(list: &[Sourced<String>]) -> String {
    let mut words: Vec<_> = list.iter().map(|word| word.value.clone()).collect();
    words.sort();
    words.join(" ")
}

/// The test files of `globs` that the project has. The old form listed other files too, which the
/// test tool then left out by their names. The list itself when the project has none of them,
/// because a recipe makes them.
fn tests_of(globs: &[String], paths: &[String]) -> String {
    let chosen = Globs::new(globs.iter().map(String::as_str));
    let is_test = |path: &&String| {
        let name = path.rsplit('/').next().unwrap_or_default();
        ["test", "spec"].iter().any(|word| name.contains(word))
    };
    let mut files: Vec<&str> = paths
        .iter()
        .filter(|path| chosen.holds(path))
        .filter(is_test)
        .map(String::as_str)
        .collect();
    if files.is_empty() {
        return globs.join(" ");
    }
    files.sort_unstable();
    files.join(" ")
}

/// The test files from the main folder, wherever the tests start, those left out last.
fn files(def: &TargetDef) -> Vec<String> {
    let start = folder(def.cwd.as_ref().map_or("", |cwd| &cwd.value));
    let mut files: Vec<String> = match &def.test_files {
        Some(files) => {
            let root = files.value.root.as_ref().map_or(start, |root| folder(root));
            files
                .value
                .patterns
                .iter()
                .map(|glob| joined(&root, glob))
                .collect()
        }
        None => def
            .paths
            .iter()
            .map(|path| joined(&start, &path.value))
            .collect(),
    };
    files.sort_by_key(|glob| (glob.starts_with('!'), glob.clone()));
    files
}
