//! Count literal command operands in addition to the author's input list.
//! Keep candidate names even when absent so an added file reaches the same consumer.

use super::super::{
    reach::{resource_calls, resource_scripts},
    self_selecting::base,
};
use fastgate_base::{fs::inspect, path::slashes};
use fastgate_diag::{Diagnostic, Location, codes::config::RESOURCE_INPUT};
use fastgate_workspace::config::{
    Loaded,
    keys::resource::{Bindings, ResourceCommand, ResourceDef, SCRIPTS},
};
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub(super) struct Inputs {
    pub reads: Vec<Pattern>,
    named: BTreeMap<PathBuf, Location>,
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
            named: BTreeMap::new(),
            moving: false,
        };
        this.scan(root, spec.commands(), &spec.bindings(), scripts);
        this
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
            for word in &words {
                self.name(root, word, &at);
            }
            for call in resource_calls(&words) {
                if let Some(scripts) = scripts.as_deref_mut() {
                    scripts.add(root, cmd, &call, &at);
                }
                self.moving |= moving(&call);
                for word in call {
                    self.name(root, &word, &at);
                }
            }
        }
    }

    fn name(&mut self, root: &Path, word: &str, at: &Location) {
        if let Some((_, value)) = word.split_once('=') {
            self.candidate(root, value, at);
        }
        self.candidate(root, word, at);
    }

    fn candidate(&mut self, root: &Path, word: &str, at: &Location) {
        if word.is_empty() || word.contains(['\0', '\n']) || word.contains("://") {
            return;
        }
        let Some(relative) = fastgate_base::path::project_path(root, word) else {
            return;
        };
        let rel = Path::new(&relative);
        if fastgate_base::forbidden(rel) {
            return;
        }
        self.named
            .entry(rel.to_owned())
            .or_insert_with(|| at.clone());
    }

    pub(super) fn names(&self) -> Vec<PathBuf> {
        self.named.keys().cloned().collect()
    }

    fn declared(&self) -> Option<PatternSet> {
        PatternSet::new(&self.reads, "resource inputs", &mut Vec::new())
    }

    pub(super) fn files(&self, root: &Path) -> Result<Vec<PathBuf>, String> {
        let mut files = Vec::new();
        for rel in self.named.keys() {
            let Some(meta) =
                inspect::metadata(root, rel).map_err(|_| "cannot verify named resource input")?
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

// Only check needs script diagnostics. Keep file inspection off the
// selection and pass lookup paths.
#[derive(Default)]
struct Scripts(BTreeMap<PathBuf, Location>);

impl Scripts {
    fn add(&mut self, root: &Path, step: &ResourceCommand, call: &[String], at: &Location) {
        for word in resource_scripts(call).unwrap_or_default() {
            if let Some(name) = fastgate_base::path::project_path(root, word) {
                self.record(root, Path::new(&name), at, false);
            }
        }
        let Some(command) = call.first() else { return };
        let path = step
            .env
            .get("PATH")
            .map(|s| std::ffi::OsString::from(&s.value))
            .or_else(|| crate::resource_command::inherited_search().map(Into::into));
        if let Some(path) = path
            && let Some(exe) = crate::resource_command::executable(root, &path, command)
            && let Some(file) = exe
                .to_str()
                .and_then(|s| fastgate_base::path::project_path(root, s))
        {
            self.record(root, Path::new(&file), at, true);
        }
    }

    fn record(&mut self, root: &Path, file: &Path, at: &Location, direct: bool) {
        use std::io::Read;
        if file.starts_with(SCRIPTS)
            || fastgate_base::forbidden(file)
            || self.0.contains_key(file)
            || !matches!(inspect::regular(root, file), Ok(true))
        {
            return;
        }
        if direct {
            let Ok(Some(mut input)) = fastgate_base::fs::regular::open(&root.join(file)) else {
                return;
            };
            let mut prefix = [0; 2];
            if input.read_exact(&mut prefix).is_err() || prefix != *b"#!" {
                return;
            }
        }
        self.0.insert(file.to_owned(), at.clone());
    }
}

pub fn check_resource_inputs(loaded: &Loaded) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    for (name, resource) in &loaded.project.resource {
        let service = resource.value.service.as_ref();
        if service.is_some_and(|service| service.has_reads) {
            continue;
        }
        let mut scripts = Scripts::default();
        let mut inputs = Inputs::read(&loaded.root, &resource.value, Some(&mut scripts));
        for (file, at) in scripts.0 {
            inputs.named.remove(&file);
            let Some(label) = slashes(&file) else {
                continue;
            };
            let why = format!(
                "the service `{name}` runs the script `{label}`, and fastgate can't see what the script opens. List that in the service's `reads`"
            );
            warnings.push(Diagnostic::warning(&RESOURCE_INPUT, why).at(at));
        }
        // Any other file that a command of a service names counts by itself.
        if service.is_some() {
            continue;
        }
        let declared = inputs.declared();
        for (path, at) in inputs.named {
            let Some(label) = slashes(&path) else {
                continue;
            };
            if declared
                .as_ref()
                .is_some_and(|g| g.first_covering(&label).is_some())
                || !matches!(inspect::regular(&loaded.root, &path), Ok(true))
            {
                continue;
            }

            warnings.push(
                Diagnostic::warning(
                    &RESOURCE_INPUT,
                    format!(
                        "the service `{name}` counts `{label}` as read, because a command names it"
                    ),
                )
                .at(at),
            );
        }
    }
    warnings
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
