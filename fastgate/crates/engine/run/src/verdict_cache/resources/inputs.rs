//! Count literal command operands in addition to the author's input list.
//! Keep candidate names even when absent so an added file reaches the same consumer.

use super::super::{reach::resource_calls, self_selecting::base};
use fastgate_base::{fs::inspect, path::slashes};
use fastgate_diag::{Diagnostic, Location, codes::config::RESOURCE_INPUT};
use fastgate_workspace::config::{Loaded, keys::resource::ResourceDef};
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Inputs {
    pub reads: Vec<Pattern>,
    named: BTreeMap<PathBuf, Location>,
    pub moving: bool,
}

impl Inputs {
    pub(super) fn new(root: &Path, spec: &ResourceDef) -> Self {
        let reads = spec
            .inputs
            .iter()
            .filter_map(|s| {
                Some(Pattern {
                    glob: s.value.clone(),
                    source: s.source.location(&s.key)?,
                })
            })
            .collect();
        let mut this = Self {
            reads,
            named: BTreeMap::new(),
            moving: false,
        };
        for cmd in spec.commands() {
            let Some(at) = cmd.run.source.location(&cmd.run.key) else {
                continue;
            };
            for word in &cmd.run.value {
                this.name(root, word, &at);
            }
            for words in resource_calls(&cmd.run.value) {
                this.moving |= moving(&words);
                for word in words {
                    this.name(root, &word, &at);
                }
            }
        }
        this
    }

    pub(super) fn expanded(
        &mut self,
        root: &Path,
        spec: &ResourceDef,
        vars: &fastgate_workspace::config::keys::resource::Bindings<'_>,
    ) {
        for cmd in spec.commands() {
            let Some(at) = cmd.run.source.location(&cmd.run.key) else {
                continue;
            };
            for word in cmd
                .run
                .value
                .iter()
                .skip(1)
                .filter(|s| s.contains(['{', '}']))
            {
                if let Ok(word) = vars.expand(word) {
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

pub fn check_resource_inputs(loaded: &Loaded) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    for (name, resource) in &loaded.project.resource {
        let inputs = Inputs::new(&loaded.root, &resource.value);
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
                        "resource `{name}` adds `{label}` to inputs because a command names it"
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
