//! A loaded project: its settings, the layers and files that they came from, and whether the disk
//! still says the same.

use super::form::Sources;
use super::{LoadOptions, MachineFolder};
use crate::config::build::join::Place;
use crate::config::build::reserve::AdmissionReserve;
use crate::config::build::resolve::Config;
use crate::config::build::settings::TargetSettingsReport;
use crate::config::form::lower::Absent;
use crate::config::keys::project::ProjectFile;
use crate::config::tree::Node;
use fastgate_base::fs::inspect::{self, Identity};
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Which layer a tree came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerKind {
    /// This computer's settings.
    Global,
    /// What stays free on this computer, which no project sets.
    Reserve,
    /// The project's files with everything above them.
    Project,
    /// The project's `.fastignore`.
    Include,
}

/// One layer as read, before merging.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub kind: LayerKind,
    /// The file, absolute, for a file layer.
    pub file: Option<PathBuf>,
    pub tree: Node,
}

/// How an observed configuration path participates in a project load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFile {
    Required,
    Optional,
}

/// A loaded project.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub(super) rule_index: Option<(crate::git::Repo, Option<Identity>)>,
    pub missing_rule: Option<String>,
    /// The folder that holds `.fastgate/`, the root of every path in the config.
    pub root: PathBuf,
    pub machine_folder: Option<MachineFolder>,
    /// The project file, absolute.
    pub file: PathBuf,
    /// Every layer that set something, lowest first.
    pub layers: Vec<Layer>,
    /// Every config file of the project beside its main one, even one without a key.
    pub includes: Vec<PathBuf>,
    /// What the files of `.fastgate/` were read from.
    pub(super) sources: Sources,
    /// The settings that some pass counts, on first use.
    pub(super) counted: OnceLock<serde_json::Map<String, serde_json::Value>>,
    /// Project-relative Cargo output declarations, only for diagnostics.
    pub(super) target_dirs: OnceLock<Vec<(String, PathBuf)>>,
    /// Every config path consulted, including empty and missing optional files.
    pub consulted_files: BTreeMap<PathBuf, ConfigFile>,
    /// What each consulted file held when it was read: its text, or `None` when it was absent.
    pub(super) contents: BTreeMap<PathBuf, Option<String>>,
    /// Each `.git` the upward walk found absent before it reached the project file. One that
    /// appears ends the walk below the project, so the same options would find no config.
    pub(super) boundaries: Vec<PathBuf>,
    /// The options this config was loaded with.
    pub options: LoadOptions,
    /// All layers merged: every value in force, each with its source.
    pub tree: Node,
    /// The typed file read from `tree`, with defaults filled in.
    pub project: ProjectFile,
    /// Machine defaults plus any reserve supplied by this invocation.
    pub reserve: AdmissionReserve,
    pub config: Config,
    /// Winning setting places per target, beside `Run.settings`, for `run --json`. Computed on
    /// demand and never hashed.
    pub(super) setting_sources: OnceLock<BTreeMap<String, BTreeMap<String, Place>>>,
    /// `config.model` validated and compiled, once: every glob built and every name checked.
    pub compiled: crate::select::Compiled,
    /// One budget per service across the rungs and workers of a run.
    pub service_memory: std::sync::Arc<
        std::sync::Mutex<BTreeMap<String, crate::config::keys::resource::ServiceMemory>>,
    >,
    pub warnings: Vec<Diagnostic>,
}

impl Loaded {
    /// Reuse the verified home layer. An alternate settings folder cannot
    /// opt the machine into RAM builds on behalf of its owner.
    pub fn ram_settings(
        &self,
        home: &Path,
    ) -> Result<crate::config::global::RamSection, Vec<Diagnostic>> {
        if self.machine_folder.as_ref().is_none_or(|f| f.path != home) {
            return super::load_global(home).map(|loaded| loaded.global.ram);
        }
        let node = self
            .layers
            .iter()
            .find(|l| l.kind == LayerKind::Global)
            .and_then(|l| l.tree.at(&["ram"]));
        let Some(node) = node else {
            return Ok(Default::default());
        };
        let sink = crate::config::de::Sink::default();
        crate::config::de::read(node, "ram", &sink).ok_or_else(|| sink.into_diagnostics())
    }

    /// Explicit target directories, including targets outside the selection.
    /// A declaration neither proves a writer nor excludes another suite's reads.
    pub fn declared_target_dirs(&self) -> &[(String, PathBuf)] {
        self.target_dirs.get_or_init(|| {
            self.config
                .runs
                .iter()
                .filter_map(|(name, run)| {
                    let crate::config::RunKind::Rust(test) = &run.kind else {
                        return None;
                    };
                    let cwd = run.cwd.as_deref().unwrap_or(&self.root);
                    let absolute = cwd.join(test.build.target_dir.as_ref()?);
                    let root = absolute.strip_prefix(&self.root).ok()?;
                    (!root.as_os_str().is_empty()).then(|| (name.clone(), root.to_owned()))
                })
                .collect()
        })
    }

    /// Every file that this load looked for, with its text, or `None` when it was not there.
    #[cfg(feature = "schema")]
    pub(in crate::config) fn read_files(
        &self,
    ) -> impl Iterator<Item = (&PathBuf, Option<&String>)> {
        let files = self.contents.iter();
        files.map(|(file, text)| (file, text.as_ref()))
    }

    /// The original contents of a configuration file, before merging and overrides.
    pub fn loaded_bytes(&self, path: &Path) -> Option<&[u8]> {
        self.contents.get(path)?.as_deref().map(str::as_bytes)
    }

    pub fn show_insights(&self) -> bool {
        self.config.show_insights
    }

    /// Winning setting places per target, beside `Run.settings`, for `run --json`.
    pub fn setting_sources(&self) -> &BTreeMap<String, BTreeMap<String, Place>> {
        self.setting_sources.get_or_init(|| {
            crate::config::build::settings::collect_all_sources(
                &self.layers,
                &self.project,
                &self.config.runs,
            )
        })
    }

    /// Effective settings and winning places for `target`, for `run --json`.
    pub fn target_settings_report(&self, target: &str) -> Option<TargetSettingsReport> {
        let run = self.config.runs.get(target)?;
        Some(TargetSettingsReport {
            settings: run.settings.clone(),
            sources: self
                .setting_sources()
                .get(target)
                .cloned()
                .unwrap_or_default(),
        })
    }

    /// The project-relative file behind a validated binding, including any subfolders.
    pub fn resource_path(&self, name: &str) -> &Path {
        self.project.resource[name]
            .source
            .file()
            .expect("only a project resource file can define a resource")
    }

    /// The project's files as people wrote them, merged.
    pub fn written(&self) -> &Node {
        &self.sources.tree
    }

    /// What those files were merged from, the lowest first, the variables and the flags last.
    pub(in crate::config) fn levels(&self) -> &[Node] {
        &self.sources.levels
    }

    /// The checks that do the `kind` of check, such as `typecheck`, for one boundary or for all.
    /// Boundaries can share one, and a lint that checks the types too stands for the type check.
    pub fn checks_for<'a>(&'a self, kind: &'a str, boundary: Option<&'a str>) -> BTreeSet<&'a str> {
        let wanted = move |of: &str, does: &str| {
            does == kind && boundary.is_none_or(|boundary| boundary == of)
        };
        self.sources.checks(wanted).collect()
    }

    /// Each boundary's lint, format or type check that it doesn't have although nobody wrote so.
    pub fn absent(&self) -> &[Absent] {
        &self.sources.absent
    }

    /// Only a request for a type check with no units looks for a missing project behind
    /// an explicit opt-out. The gate and ordinary runs leave those files alone.
    pub fn missing_type_projects(&self) -> impl Iterator<Item = (&str, &'static str)> {
        let facts = crate::config::form::facts::Facts::new(&self.root);
        self.sources
            .type_roots
            .iter()
            .filter_map(move |(name, runner, roots)| {
                let mut missing = roots
                    .iter()
                    .map(|root| facts.check_project(*runner, root).err());
                let file = missing.next()??;
                missing
                    .all(|other| other == Some(file))
                    .then_some((name.as_str(), file))
            })
    }

    /// Whether the boundary has a language. Without one it has no lint and no type check of its own,
    /// and says nothing about them.
    pub fn has_language(&self, boundary: &str) -> bool {
        let key = ["boundaries", boundary, "language"];
        self.sources.tree.at(&key).is_some()
    }

    /// Whether loading again with the same options would read the same thing: every consulted file
    /// holds the bytes it held, every absent one is still absent, every checkout boundary the
    /// upward walk passed is still absent, and the project's folders list the same files. `false`
    /// when any of that cannot be shown, so a caller loads again to compare.
    pub fn unchanged(&self) -> bool {
        let same_index = self
            .rule_index
            .as_ref()
            .is_none_or(|(repo, index)| repo.index_identity() == *index);
        same_index
            && self.boundaries.iter().all(|path| is_gone(path))
            && self
                .consulted_files
                .keys()
                .all(|path| self.is_as_read(path))
            && self.sources.unchanged()
    }

    /// The files and folders of the config that are not as the load found them, for a message to
    /// name. It reads them all again.
    pub fn moved(&self) -> impl Iterator<Item = &Path> {
        let files = self.consulted_files.keys();
        let files = files.filter(|path| !self.is_as_read(path));
        files.chain(self.sources.moved()).map(PathBuf::as_path)
    }

    /// Whether the consulted file at `path` is what the load found there.
    fn is_as_read(&self, path: &Path) -> bool {
        match self.contents.get(path) {
            Some(Some(text)) => {
                let own = !path.ends_with(super::FASTIGNORE)
                    || path.strip_prefix(&self.root).is_ok_and(|inside| {
                        inspect::regular(&self.root, inside).is_ok_and(|present| present)
                    });
                own && super::read_regular(path).is_ok_and(|now| now == *text)
            }
            Some(None) => is_gone(path),
            None => false,
        }
    }

    /// Every file that this config was read from, absolute.
    pub fn config_files(&self) -> impl Iterator<Item = &Path> {
        let layers = self.layers.iter().filter_map(|layer| layer.file.as_ref());
        let files = std::iter::once(&self.file)
            .chain(layers)
            .chain(&self.includes);
        files.map(PathBuf::as_path)
    }
}

/// Whether nothing is at `path`, not even a link that leads nowhere.
fn is_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}
