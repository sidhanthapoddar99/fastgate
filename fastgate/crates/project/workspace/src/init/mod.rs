//! Finds the projects of a repository from its file list and their manifests, and writes the
//! smallest config that tests them. No tool of the project starts. What the manifests do not prove
//! becomes no target: it is left out, with the reason.

mod cmake;
mod cover;
mod dotnet;
mod go;
mod javascript;
mod links;
pub mod project_folder;
mod python;
mod render;
mod rust;
#[cfg(test)]
mod tests;
pub(crate) mod tree;
mod unity;

pub use cover::uncovered;

use crate::config::de::Sourced;
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::runner_is_built;
use links::Project;
use std::path::Path;
use tree::{Tree, folder};

/// What the manifests of one repository say about its tests.
#[derive(Debug, Default)]
pub struct Found {
    pub targets: Vec<Target>,
    lanes: Vec<links::Lane>,
    pub left_out: Vec<LeftOut>,
}

/// One target, as the config's own type, so no key can be written that the loader does not know.
#[derive(Debug)]
pub struct Target {
    pub name: String,
    /// The manifest that proves it.
    pub source: String,
    pub config: TargetDef,
    family: &'static str,
}

impl Target {
    /// Its folder from the project root, empty for the root itself.
    pub fn at(&self) -> &str {
        folder(&self.source)
    }
}

/// Something that could be tested and has no target.
#[derive(Debug)]
pub struct LeftOut {
    pub at: String,
    pub why: String,
}

/// Finds the projects among `files`, the paths under `root` that Git tracks or would add.
pub fn scan(root: &Path, files: &[String]) -> Found {
    scan_with(root, files, &runner_is_built)
}

fn scan_with(root: &Path, files: &[String], built: &dyn Fn(Runner) -> bool) -> Found {
    let mut scan = Scan {
        tree: Tree::new(root, files),
        built,
        found: Found::default(),
        projects: Vec::new(),
    };
    rust::find(&mut scan);
    go::find(&mut scan);
    python::find(&mut scan);
    javascript::find(&mut scan);
    cmake::find(&mut scan);
    dotnet::find(&mut scan);
    unity::find(&mut scan);
    scan.found.lanes = links::lanes(&mut scan.found.targets, &scan.projects, &scan.tree);
    scan.found
}

/// One scan while it runs.
struct Scan<'a> {
    tree: Tree<'a>,
    /// Whether this version can run a target of the runner.
    built: &'a dyn Fn(Runner) -> bool,
    found: Found,
    /// Every manifest with what it needs, also those that give no target.
    projects: Vec<Project>,
}

impl Scan<'_> {
    /// Adds a target in the folder of `source`, with the folder in its name.
    fn add(&mut self, family: &'static str, source: &str, config: TargetDef) {
        let label = folder(source).replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "-");
        let mut name = format!("{family}-{}", label.trim_matches('-'));
        name.truncate(name.trim_end_matches('-').len());
        // `a/b` and `a-b` give one name.
        while self.found.targets.iter().any(|target| target.name == name) {
            name.push_str("-2");
        }
        let source = source.to_owned();
        let target = Target {
            name,
            source,
            config,
            family,
        };
        self.found.targets.push(target);
    }

    fn leave(&mut self, at: &str, why: impl Into<String>) {
        let (at, why) = (at.to_owned(), why.into());
        self.found.left_out.push(LeftOut { at, why });
    }

    /// The value of a manifest, or a note that it could not be read. One broken manifest never
    /// hides the other projects.
    fn kept<T>(&mut self, file: &str, read: Result<T, String>) -> Option<T> {
        read.map_err(|why| self.leave(file, why)).ok()
    }

    /// A target of `runner` in `at`, or the project's own command while this version cannot run it.
    fn suite(&self, runner: Runner, at: &str, command: &[&str]) -> TargetDef {
        if (self.built)(runner) {
            in_folder(runner, at)
        } else {
            command_in(at, command)
        }
    }
}

/// A definition that sets its runner alone.
fn blank(runner: Runner) -> TargetDef {
    serde_json::from_value(serde_json::json!({ "runner": runner }))
        .expect("every key but the runner has a default")
}

fn in_folder(runner: Runner, at: &str) -> TargetDef {
    let mut config = blank(runner);
    config.cwd = (!at.is_empty()).then(|| text(at));
    config
}

fn command_in(at: &str, command: &[&str]) -> TargetDef {
    let mut config = in_folder(Runner::Command, at);
    let command = command.iter().copied().map(str::to_owned).collect();
    config.command = Some(Sourced::default_value(command));
    config
}

fn text(value: impl Into<String>) -> Sourced<String> {
    Sourced::default_value(value.into())
}
