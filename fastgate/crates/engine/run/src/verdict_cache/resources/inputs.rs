//! Count literal command operands in addition to the author's input list.
//! Keep candidate names even when absent so an added file reaches the same consumer.

mod warnings;

use super::super::{named, reach::resource_calls, self_selecting::base};
use fastgate_base::{fs::inspect, path::slashes};
use fastgate_cache::files::Files;
use fastgate_diag::Location;
use fastgate_workspace::config::{
    Loaded,
    keys::{
        resource::{Bindings, ResourceCommand, ResourceDef},
        service::ServiceDef,
    },
};
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use warnings::Scripts;
pub use warnings::check_resource_inputs;

#[derive(Clone, Default)]
pub(super) struct Inputs {
    pub reads: Vec<Pattern>,
    named: BTreeMap<PathBuf, Location>,
    /// What its commands write themselves.
    written: Vec<Pattern>,
    /// The first command.
    first: Option<Location>,
    /// The first command that gets the whole project.
    whole: Option<Location>,
    pub moving: bool,
}

impl Inputs {
    pub(super) fn new(root: &Path, spec: &ResourceDef) -> Self {
        Self::read(root, spec, None)
    }

    fn read(root: &Path, spec: &ResourceDef, scripts: Option<&mut Scripts>) -> Self {
        let reads = spec.input_patterns(root);
        let mut this = Self {
            reads,
            ..Self::default()
        };
        match &spec.service {
            Some(service) => this.service(root, spec, service, scripts),
            None => this.scan(root, spec.commands(), &spec.bindings(), scripts),
        }
        this
    }

    /// Every command of a service, also the one that ends it, and its `env`.
    fn service(
        &mut self,
        root: &Path,
        spec: &ResourceDef,
        service: &ServiceDef,
        mut scripts: Option<&mut Scripts>,
    ) {
        let project = root.to_string_lossy();
        let ends = spec.release.iter().flat_map(|lines| &lines.value);
        for cmd in spec.commands().chain(ends) {
            let words = cmd.run.value.iter();
            let words: Vec<_> = words.map(|word| service.filled(&project, word)).collect();
            if let Some(at) = cmd.run.source.location(&cmd.run.key) {
                self.line(root, (cmd, &words), &at, scripts.as_deref_mut());
            }
        }
        for text in service.env.values() {
            if let Some(at) = text.source.location(&text.key) {
                self.name(root, &service.filled(&project, &text.value), &at);
            }
        }
        let written = service.writes.iter();
        self.written = written
            .map(|text| Pattern::in_file(text.value.clone(), root))
            .collect();
    }

    pub(super) fn expanded(&mut self, root: &Path, spec: &ResourceDef, vars: &Bindings<'_>) {
        self.include(root, spec.commands(), vars);
    }

    pub(super) fn include<'a>(
        &mut self,
        root: &Path,
        commands: impl Iterator<Item = &'a ResourceCommand>,
        vars: &Bindings<'_>,
    ) {
        self.scan(root, commands, vars, None)
    }

    fn scan<'a>(
        &mut self,
        root: &Path,
        commands: impl Iterator<Item = &'a ResourceCommand>,
        vars: &Bindings<'_>,
        mut scripts: Option<&mut Scripts>,
    ) {
        for cmd in commands {
            let Some(at) = cmd.run.source.location(&cmd.run.key) else {
                continue;
            };
            let words = crate::resource_command::evidence_words(cmd, vars);
            self.line(root, (cmd, &words), &at, scripts.as_deref_mut());
        }
    }

    fn line(
        &mut self,
        root: &Path,
        (cmd, words): (&ResourceCommand, &[String]),
        at: &Location,
        mut scripts: Option<&mut Scripts>,
    ) {
        self.first.get_or_insert_with(|| at.clone());
        for word in words {
            self.name(root, word, at);
        }
        for call in resource_calls(words) {
            if let Some(scripts) = scripts.as_deref_mut() {
                scripts.add(root, cmd, &call, at);
            }
            self.moving |= moving(&call);
            for word in &call {
                self.name(root, word, at);
            }
            // The first word is the program, such as the `.` of a shell.
            let mut given = call.iter().skip(1);
            if given.any(|word| named::whole_project(root, root, word)) {
                self.whole.get_or_insert_with(|| at.clone());
            }
        }
    }

    fn name(&mut self, root: &Path, word: &str, at: &Location) {
        for path in named::paths(root, root, word) {
            self.named.entry(path).or_insert_with(|| at.clone());
        }
    }

    /// What the commands name, without what they write themselves.
    pub(super) fn names(&self) -> Vec<PathBuf> {
        let made = self.made();
        let named = self.named.keys().filter(|path| !made(path));
        named.cloned().collect()
    }

    fn declared(&self) -> Option<PatternSet> {
        PatternSet::new(&self.reads, "resource inputs", &mut Vec::new())
    }

    /// Whether a word names a folder.
    pub(super) fn has_folders(&self, root: &Path) -> bool {
        self.folders(root).next().is_some()
    }

    fn folders<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = &'a PathBuf> {
        let named = self.named.keys();
        named
            .filter(|path| matches!(inspect::metadata(root, path), Ok(Some(meta)) if meta.is_dir()))
    }

    /// What Git lists in the named folders, by whole paths, without what the commands write there.
    pub(super) fn within(&self, root: &Path, files: &Files) -> Vec<PathBuf> {
        let made = self.made();
        let folders = self.folders(root);
        let listed = folders.flat_map(|folder| files.under(&root.join(folder)));
        let own = |path: &PathBuf| !path.strip_prefix(root).is_ok_and(&made);
        listed.filter(own).collect()
    }

    /// Whether the commands write a file themselves, by its path from the project's main folder.
    fn made(&self) -> impl Fn(&Path) -> bool {
        let written = PatternSet::new(&self.written, "service writes", &mut Vec::new());
        move |path| {
            let written = written.as_ref().zip(slashes(path));
            written.is_some_and(|(set, label)| set.first_covering(&label).is_some())
        }
    }

    pub(super) fn files(&self, root: &Path) -> Result<Vec<PathBuf>, String> {
        let mut files = Vec::new();
        for rel in self.names() {
            let Some(meta) =
                inspect::metadata(root, &rel).map_err(|_| "cannot verify named resource input")?
            else {
                continue;
            };
            if meta.is_file() {
                files.push(root.join(rel));
            } else if !meta.is_dir() {
                return Err("a named resource input is not a regular file".into());
            }
        }
        Ok(files)
    }
}

fn moving(words: &[String]) -> bool {
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    match base(program) {
        "curl" | "wget" => args.iter().any(|v| v.contains("://")),
        "git" => args
            .iter()
            .any(|a| matches!(a.as_str(), "clone" | "fetch" | "pull")),
        "docker" | "podman" => {
            args.iter()
                .any(|a| matches!(a.as_str(), "pull" | "run" | "create" | "build"))
                && !args
                    .iter()
                    .any(|a| a.contains("@sha256:") || a.starts_with("sha256:"))
        }
        _ => false,
    }
}

/// A changed resource is a reason to run the entire leaf. Keep the old operand of a deletion.
pub fn resource_changes(loaded: &Loaded, paths: &[String]) -> BTreeMap<String, String> {
    let mut moved = BTreeMap::new();
    if paths.is_empty() {
        return moved;
    }
    for (name, resource) in &loaded.project.resource {
        let inputs = Inputs::new(&loaded.root, &resource.value);
        let patterns = inputs.declared();
        if let Some(path) = paths.iter().find(|p| {
            let file = Path::new(p);
            loaded.resource_path(name) == file
                || inputs.named.contains_key(file)
                || patterns
                    .as_ref()
                    .is_none_or(|g| g.first_covering(p).is_some())
        }) {
            moved.insert(name.clone(), path.clone());
        }
    }
    moved
}
