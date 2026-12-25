//! Finds and loads a project's config from every layer, lowest first: built-in defaults, the
//! global config, the project file and its includes, `fastgate.extra.json`, `fastgate.local.toml`, `FASTGATE_*`
//! variables and flags. Each layer is a tree with the source of every value; the layers merge
//! into one tree, and the typed config is read from that.

pub mod boundary_file;
mod discover;
mod enter;
mod folded;
pub(in crate::config) mod folder;
mod form;
mod from_machine;
pub(in crate::config) mod include;
mod inherit;
mod layers;
#[cfg(test)]
mod layout_tests;
mod lenient;
mod machine;
pub(in crate::config) mod migrate;
pub(in crate::config) mod old_layout;
pub(in crate::config) mod path;
pub(in crate::config) mod pattern;
pub mod process;
pub(in crate::config) mod roles;
mod rules;
mod versions;

pub use discover::{find, root_of};
pub use enter::{Enter, Named};
use fastgate_base::config_files::{MAIN, OLD_MAIN};
pub use folder::{
    FASTIGNORE, LOCAL_FOLDER, PROJECT_FOLDER, in_project_folder, is_home as folder_is_home,
};
pub use include::IncludeGlobs;
pub(in crate::config) use layers::config_text;
#[cfg(feature = "schema")]
pub(in crate::config) use layers::read_regular;
use layers::{Found, MachineRole, project_layers};
pub use machine::MachineFolder;
pub use versions::{OLDEST_CONFIG, OLDEST_TOML};

use crate::config::build::check;
use crate::config::build::join::Place;
use crate::config::build::read::read_project;
use crate::config::build::resolve::{Config, resolve};
use crate::config::build::settings::TargetSettingsReport;
use crate::config::de::{Sink, Sourced};
use crate::config::form::files;
use crate::config::keys::global::{
    GlobalFile, MACHINE_KEYS, PASS_LIMIT, RunGraph, SHARED_SECTIONS,
};
use crate::config::keys::options::{FlagValue, Words, env_layer, flag_layer};
use crate::config::keys::project::ProjectFile;
use crate::config::keys::recipe::BlockDef;
use crate::config::keys::resource::ResourceDef;
use crate::config::migrate::form::databases;
use crate::config::tree::Node;
use crate::config::tree::merge::{Policy, merge};
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The extra JSON's name, beside the project file.
pub const EXTRA_FILE: &str = "fastgate.extra.json";

/// The checkout-local TOML override, beside the project file.
pub const LOCAL_FILE: &str = "fastgate.local.toml";

/// Where the project file is: walked up to from a folder, or named outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Find {
    /// The first `fastgate.toml` in this folder or one above it.
    Upward(PathBuf),
    /// This file. Its folder is the project root.
    File(PathBuf),
}

/// Everything a load reads besides the files themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadOptions {
    pub find: Find,
    /// fastgate's home, which holds the global config. `None` reads no global config.
    pub home: Option<PathBuf>,
    /// The `FASTGATE_*` variables.
    pub env: BTreeMap<String, String>,
    /// Option values from flags, in the order given; a later one wins.
    pub flags: Vec<FlagValue>,
    /// The running fastgate version, compared against `[general] min-version` when present.
    pub running_version: Option<String>,
}

impl LoadOptions {
    /// Options with no global config, variables or flags: the project's files alone.
    pub fn files_only(find: Find) -> Self {
        Self {
            find,
            home: None,
            env: BTreeMap::new(),
            flags: Vec::new(),
            running_version: None,
        }
    }

    /// The `--set <key>=<value>` overrides passed on the command line, in order.
    pub fn set_args(&self) -> Vec<&str> {
        self.flags
            .iter()
            .filter_map(|flag| match flag {
                FlagValue::Set(raw) => Some(raw.as_str()),
                FlagValue::Option { .. } => None,
            })
            .collect()
    }
}

/// Which layer a tree came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerKind {
    Global,
    Reserve,
    Project,
    Include,
    Extra,
    Local,
    Env,
    Flags,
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
    /// One of the machine and of no project, which may be absent.
    Machine,
}

/// A loaded project.
#[derive(Debug, Clone)]
pub struct Loaded {
    rule_index: Option<(
        crate::git::Repo,
        Option<fastgate_base::fs::inspect::Identity>,
    )>,
    pub missing_rule: Option<String>,
    /// The folder that holds the project file, the root of every path in it.
    pub root: PathBuf,
    pub machine_folder: Option<MachineFolder>,
    /// The project file, absolute.
    pub file: PathBuf,
    /// Every layer that set something, lowest first.
    pub layers: Vec<Layer>,
    /// Every resolved include, even when its file contributes no keys.
    pub includes: Vec<PathBuf>,
    /// What the files of `.fastgate/` were read from, for a project that has that form.
    sources: Option<form::Sources>,
    /// The settings that some pass counts, on first use.
    counted: OnceLock<serde_json::Map<String, serde_json::Value>>,
    /// The globs of the project's own folder; none when that folder is fastgate's home.
    folder_globs: Vec<Sourced<String>>,
    /// `project.general.include` and `folder_globs` compiled against `root`, on first use.
    declared: OnceLock<(include::Declarations, include::Declarations)>,
    /// Project-relative Cargo output declarations, only for diagnostics.
    target_dirs: OnceLock<Vec<(String, PathBuf)>>,
    /// See [`Self::from_machine`].
    from_machine: OnceLock<String>,
    /// Every config path consulted, including empty and missing optional files.
    pub consulted_files: BTreeMap<PathBuf, ConfigFile>,
    /// The directory listings and matches consulted by include globs, if any.
    pub include_globs: Option<IncludeGlobs>,
    /// What each consulted file held when it was read: its text, or `None` when it was absent.
    contents: BTreeMap<PathBuf, Option<String>>,
    /// Each `.git` the upward walk found absent before it reached the project file. One that
    /// appears ends the walk below the project, so the same options would find no config.
    boundaries: Vec<PathBuf>,
    /// The options this config was loaded with.
    pub options: LoadOptions,
    /// All layers merged: every value in force, each with its source.
    pub tree: Node,
    /// The typed file read from `tree`, with defaults filled in.
    pub project: ProjectFile,
    /// Machine defaults plus any reserve supplied by this invocation.
    pub reserve: crate::config::build::reserve::AdmissionReserve,
    pub config: Config,
    /// Winning setting places per target, beside `Run.settings`, for `run --json`. Computed on
    /// demand and never hashed.
    setting_sources: OnceLock<BTreeMap<String, BTreeMap<String, Place>>>,
    /// `config.model` validated and compiled, once: every glob built and every name checked.
    pub compiled: crate::select::Compiled,
    pub warnings: Vec<Diagnostic>,
}

impl Loaded {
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

    /// Only remember an override. An inherited limit follows the machine at prune time.
    pub fn pass_limit_override(&self) -> Option<u64> {
        self.layers
            .iter()
            .rev()
            .any(|layer| {
                !matches!(layer.kind, LayerKind::Global | LayerKind::Reserve)
                    && layer.tree.at(&PASS_LIMIT).is_some()
            })
            .then_some(self.project.retention.max_pass_bytes)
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

    /// Whether the target says that its checkout's own path can affect its result, so a pass
    /// serves only the checkout that made it.
    pub fn bound_to_checkout(&self, target: &str) -> bool {
        self.project
            .target
            .get(target)
            .and_then(|target| target.value.path_independent.as_ref())
            .is_some_and(|setting| !setting.value)
    }

    /// The project-relative file behind a validated binding, including any subfolders.
    pub fn resource_path(&self, name: &str) -> &Path {
        self.project.resource[name]
            .source
            .file()
            .expect("only a project resource file can define a resource")
    }

    /// The project's files as people wrote them, merged, when it has the form of `.fastgate/`.
    pub fn written(&self) -> Option<&Node> {
        self.sources.as_ref().map(|sources| &sources.tree)
    }

    /// What those files were merged from, the lowest first, the variables and the flags last.
    pub(in crate::config) fn levels(&self) -> &[Node] {
        self.sources.as_ref().map_or(&[], |sources| &sources.levels)
    }

    /// The checks that do the `kind` of check, such as `typecheck`, for one boundary or for all.
    /// Boundaries can share one, and a lint that checks the types too stands for the type check.
    pub fn checks_for<'a>(&'a self, kind: &'a str, boundary: Option<&'a str>) -> BTreeSet<&'a str> {
        let wanted = move |of: &str, does: &str| {
            does == kind && boundary.is_none_or(|boundary| boundary == of)
        };
        let sources = self.sources.iter();
        sources.flat_map(|at| at.checks(wanted)).collect()
    }

    /// Each boundary's lint, format or type check that it doesn't have although nobody wrote so.
    pub fn absent(&self) -> &[super::form::lower::Absent] {
        self.sources.as_ref().map_or(&[], |sources| &sources.absent)
    }

    /// Whether the boundary has a language. Without one it has no lint and no type check of its own,
    /// and says nothing about them.
    pub fn has_language(&self, boundary: &str) -> bool {
        let key = ["boundaries", boundary, "language"];
        let sources = self.sources.as_ref();
        sources.is_none_or(|sources| sources.tree.at(&key).is_some())
    }

    /// Resource definitions are config for trust checks, but inputs only of their own consumers.
    pub fn resource_file(&self, file: &Path) -> bool {
        folder::Part::of(&self.root, file) == Some(folder::Part::Resource)
    }

    /// Each consulted config path that a pass of the project is keyed by: all of them, except the
    /// machine's, of which a pass counts [`Self::from_machine`], and the project files that the walk
    /// up from the caller's folder found absent below the root. Those depend on the folder alone,
    /// and one that appears makes its folder a project of its own.
    ///
    /// With the form of `.fastgate/` a pass counts the values instead, so there is none here.
    pub fn keyed_configs(&self) -> impl Iterator<Item = &PathBuf> {
        let passed = |path: &Path| {
            let name = path.file_name().and_then(|name| name.to_str());
            let old = matches!(name, Some(OLD_MAIN | discover::LEGACY_PROJECT_FILE));
            let main = form::is_main(path);
            let folder = path.ancestors().nth(if main { 2 } else { 1 });
            (old || main)
                && folder.is_some_and(|dir| dir != self.root && dir.starts_with(&self.root))
                && self.contents.get(path) == Some(&None)
        };
        let by_content = self.sources.is_none();
        let files = self.consulted_files.keys();
        files.filter(move |path| by_content && !passed(path) && !self.is_machine_file(path))
    }

    /// Whether loading again with the same options would read the same thing: every consulted file
    /// holds the bytes it held, every absent one is still absent, every checkout boundary the
    /// upward walk passed is still absent, and each include glob sees the same listings. `false`
    /// when any of that cannot be shown, so a caller loads again to compare.
    pub fn unchanged(&self, until: std::time::Instant) -> bool {
        let gone = |path: &Path| {
            std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        self.rule_index
            .as_ref()
            .is_none_or(|(repo, index)| repo.index_identity() == *index)
            && self.boundaries.iter().all(|path| gone(path))
            && self
                .consulted_files
                .keys()
                .all(|path| match self.contents.get(path) {
                    Some(Some(text)) => {
                        (!path.ends_with(FASTIGNORE)
                            || path.strip_prefix(&self.root).is_ok_and(|p| {
                                fastgate_base::fs::inspect::regular(&self.root, p)
                                    .is_ok_and(|present| present)
                            }))
                            && layers::read_regular(path).is_ok_and(|now| now == *text)
                    }
                    Some(None) => gone(path),
                    None => false,
                })
            && self
                .include_globs
                .as_ref()
                .is_none_or(|globs| globs.recheck(until))
            && self.sources.as_ref().is_none_or(form::Sources::unchanged)
    }

    /// Could a changed project-relative path belong to an include or to the project's folder, even
    /// if it was deleted?
    pub fn declares_include(&self, path: &Path) -> fastgate_diag::Result<bool> {
        if path.ends_with(FASTIGNORE) || self.declares(path) {
            return Ok(true);
        }
        let (named, folder) = self.declarations();
        let path = self.root.join(path);
        Ok(include::any_names(named, &path)? || include::any_names(folder, &path)?)
    }

    /// Could a project-relative path be a config file of the project's own folder, even if it was
    /// deleted?
    pub fn folder_declares(&self, path: &Path) -> fastgate_diag::Result<bool> {
        if path.ends_with(FASTIGNORE) || self.declares(path) {
            return Ok(true);
        }
        include::any_names(&self.declarations().1, &self.root.join(path))
    }

    /// Whether a project-relative path is a config file for this checkout alone, even one that was
    /// deleted. Git must not hold it.
    pub fn is_private(&self, path: &Path) -> bool {
        if self.sources.is_some() {
            return files::is_private(path);
        }
        path == Path::new(LOCAL_FILE)
            || (path.parent() == Some(Path::new(LOCAL_FOLDER))
                && self.folder_declares(path).unwrap_or(true))
    }

    /// Every file that this config was read from, absolute.
    pub fn config_files(&self) -> impl Iterator<Item = &Path> {
        let layers = self.layers.iter().filter_map(|layer| layer.file.as_ref());
        let files = std::iter::once(&self.file)
            .chain(layers)
            .chain(&self.includes);
        files.map(PathBuf::as_path)
    }

    fn declares(&self, path: &Path) -> bool {
        self.sources.is_some() && files::declares(path)
    }

    /// The include globs and the folder's, each compiled once, with the user's home read once.
    fn declarations(&self) -> &(include::Declarations, include::Declarations) {
        self.declared.get_or_init(|| {
            let user_home = std::env::home_dir();
            let home = user_home.as_deref();
            let compile = |globs: &[Sourced<String>]| -> include::Declarations {
                globs
                    .iter()
                    .map(|glob| include::declared(&self.root, home, glob))
                    .collect()
            };
            (
                compile(&self.project.general.include),
                compile(&self.folder_globs),
            )
        })
    }
}

/// Loads the project config. On failure, every diagnostic found, warnings included.
pub fn load(options: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    after_environment(options, Enter::NOTHING)
}

/// A command may need to restart with its selected environment. Resolve those
/// settings before asking Git, so only the final process asks about the index.
pub fn after_environment(options: &LoadOptions, enter: Enter) -> Result<Loaded, Vec<Diagnostic>> {
    load_found(options, Found::default(), enter)
}

/// Loads the project config with each file's text given in place of the disk's, so a writer can
/// check what it would write before it writes it. Each path is absolute, as a layer names it.
pub fn load_given(
    options: &LoadOptions,
    given: Vec<(PathBuf, String)>,
) -> Result<Loaded, Vec<Diagnostic>> {
    let found = Found {
        instead: given,
        ..Found::default()
    };
    load_found(options, found, Enter::NOTHING)
}

/// Loads a project in the form of fastgate 0.8, for the migration alone.
pub(in crate::config) fn load_old(
    options: &LoadOptions,
    given: Vec<(PathBuf, String)>,
) -> Result<Loaded, Vec<Diagnostic>> {
    let found = Found {
        instead: given,
        old_form: true,
        ..Found::default()
    };
    load_found(options, found, Enter::NOTHING)
}

fn load_found(
    options: &LoadOptions,
    mut found: Found,
    enter: Enter,
) -> Result<Loaded, Vec<Diagnostic>> {
    fastgate_base::trace::record_config_load();
    let _span = fastgate_base::trace::span("config_load");
    let unwritten = found.unwritten();
    let (root, file) =
        discover::find_with(&options.find, &unwritten, |path, absent| match absent {
            discover::Absent::Config => {
                found.files.insert(path.to_owned(), ConfigFile::Optional);
                found.absent(path);
            }
            discover::Absent::Boundary => found.boundaries.push(path.to_owned()),
        })
        .map_err(|d| vec![*d])?;
    let user_home = std::env::home_dir();
    let gathered = match form::is_main(&file) {
        true => {
            let place = (root.as_path(), file.as_path());
            form::gather((options, enter), place, user_home.as_deref(), &mut found)
        }
        false if !(found.old_form || form::reads_old()) => Err(vec![form::old_form(&file)]),
        false => gather(options, &root, &file, user_home.as_deref(), &mut found)
            .map_err(|fault| vec![*fault]),
    };
    let gathered = gathered.map_err(|d| with_warnings(with_root(d, &root), &found.warnings))?;
    let Gathered {
        mut layers,
        machine_folder,
        includes,
        folder_globs,
        made,
    } = gathered;
    if !found.old.is_empty() {
        return Err(with_root(found.old, &root));
    }
    // Only the move to the new form still reads these words, so no check may refuse them.
    let set_aside = found.old_form.then(|| databases::take(&mut layers));
    let mut made = made;
    let sources = made.sources.take();
    let in_folder = !folder_globs.is_empty() || sources.is_some();
    let (mut tree, mut project, mut config) = check_and_resolve(
        (&layers, in_folder, sources.is_some(), made),
        &root,
        user_home.as_deref(),
        std::mem::take(&mut found.faults),
    )
    .map_err(|faults| {
        let faults = folded::tell(faults, &root, &found.contents);
        with_warnings(with_root(faults, &root), &found.warnings)
    })?;
    if let Some(words) = set_aside {
        merge(&mut tree, words, Policy::Over, &mut Vec::new());
        inherit::apply(&mut tree);
    }
    (enter.whole)(&root, &config)?;
    let rules::LoadedRules {
        fastignore,
        rule_index,
        missing_rule,
    } = rules::load(&root, &mut found).map_err(|d| vec![*d])?;
    if !found.faults.is_empty() {
        let faults = folded::tell(found.faults, &root, &found.contents);
        return Err(with_warnings(with_root(faults, &root), &found.warnings));
    }
    project.fastignore = fastignore.clone();
    std::sync::Arc::make_mut(&mut config.model).fastignore = fastignore;
    let mut warnings = found.warnings;
    warnings.extend(with_root(
        crate::config::build::resources::unused(&project),
        &root,
    ));
    warnings.extend(with_root(
        crate::config::build::recipes::unnamed(&project),
        &root,
    ));
    warnings.extend(with_root(
        crate::config::build::skips::over(&config.runs),
        &root,
    ));
    // The checks that need the whole model: every name, glob and cover. A model that fails them
    // cannot select, so no command gets it.
    let compiled =
        crate::select::Compiled::new(std::sync::Arc::clone(&config.model)).map_err(|faults| {
            let faults = folded::tell(faults, &root, &found.contents);
            with_warnings(with_root(faults, &root), &warnings)
        })?;
    let reserve = crate::config::build::reserve::AdmissionReserve::from_layers(&layers)?;
    Ok(Loaded {
        rule_index,
        missing_rule,
        reserve,
        root,
        machine_folder,
        file,
        layers,
        includes,
        sources,
        folder_globs,
        counted: OnceLock::new(),
        declared: OnceLock::new(),
        target_dirs: OnceLock::new(),
        from_machine: OnceLock::new(),
        consulted_files: found.files,
        include_globs: found.include_globs,
        contents: found.contents,
        boundaries: found.boundaries,
        options: options.clone(),
        tree,
        project,
        config,
        setting_sources: OnceLock::new(),
        compiled,
        warnings,
    })
}

/// The global config alone, for a command that acts on the machine rather than on one project,
/// such as `queue`.
#[derive(Debug, Clone)]
pub struct LoadedGlobal {
    /// The file, which may not exist.
    pub file: PathBuf,
    /// The typed file, with defaults for every key it does not set.
    pub global: GlobalFile,
    /// The file's tree, which has the place of each key it sets.
    pub tree: Node,
    /// The normal values that it gives every project, in the words of a project's files.
    pub base: Node,
    pub warnings: Vec<Diagnostic>,
}

/// Loads the global config in the home at `home`. A missing file gives the defaults. On failure,
/// every diagnostic found, warnings included.
pub fn load_global(home: &Path) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    load_global_found(home, Found::default())
}

/// Whether this machine looks for a newer fastgate, as `general.check-updates` says. A file that
/// does not load is a no, because it may hold the key that turns the look off.
pub fn check_updates(home: &Path) -> bool {
    load_global(home).is_ok_and(|loaded| loaded.global.general.check_updates.value)
}

/// What this machine keeps run graphs for, as `cache.run-graph` says. A file that does not load turns
/// them off, because it may hold the key that does.
pub fn run_graph(home: &Path) -> RunGraph {
    load_global(home).map_or(RunGraph::Off, |loaded| loaded.global.cache.run_graph.value)
}

/// The global config in the home at `home`, with `text` read as its `fastgate.yaml` whatever the disk
/// holds.
pub fn load_global_instead(home: &Path, text: &str) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    load_global_given(home, vec![(home.join(MAIN), text.to_owned())])
}

/// The global config in the home at `home`, with each file's text given in place of the disk's.
pub fn load_global_given(
    home: &Path,
    given: Vec<(PathBuf, String)>,
) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    let found = Found {
        instead: given,
        ..Found::default()
    };
    load_global_found(home, found)
}

/// Loads the settings that fastgate 0.8 kept in `home`, for the migration alone.
pub(in crate::config) fn load_old_global(home: &Path) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    let found = Found {
        old_form: true,
        ..Found::default()
    };
    load_global_found(home, found)
}

fn load_global_found(home: &Path, mut found: Found) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    let (file, layer, base) = if found.old_form {
        let file = home.join(OLD_MAIN);
        let layer = layers::global_layer(&file, MachineRole::Home, &mut found);
        (file, layer, Node::empty_table())
    } else {
        let mut read = form::read_home(home, MachineRole::Home, &mut found);
        (form::home_file(home), read.layers.pop(), read.base)
    };
    found.warn_of_limits();
    let mut faults = found.faults;
    let mut global = GlobalFile::default();
    let mut tree = Node::empty_table();
    if let Some(layer) = layer {
        add_new(&mut faults, check::global_layer(&layer.tree));
        let sink = Sink::default();
        if let Some(read) = crate::config::de::read::<GlobalFile>(&layer.tree, "", &sink) {
            global = read;
        }
        let fresh = sink
            .into_diagnostics()
            .into_iter()
            .filter(|d| !follows(d, &faults))
            .collect();
        add_new(&mut faults, fresh);
        tree = layer.tree;
    }
    if faults.is_empty() {
        Ok(LoadedGlobal {
            file,
            global,
            tree,
            base,
            warnings: found.warnings,
        })
    } else {
        Err(with_warnings(faults, &found.warnings))
    }
}

struct Gathered {
    layers: Vec<Layer>,
    machine_folder: Option<MachineFolder>,
    includes: Vec<PathBuf>,
    folder_globs: Vec<Sourced<String>>,
    made: Made,
}

/// What the files of `.fastgate/` give beside the layers.
#[derive(Default)]
struct Made {
    recipes: BTreeMap<String, Sourced<BlockDef>>,
    resources: BTreeMap<String, Sourced<ResourceDef>>,
    sources: Option<form::Sources>,
}

/// Every layer that sets something, lowest first, and the full include membership.
fn gather(
    options: &LoadOptions,
    root: &Path,
    file: &Path,
    user_home: Option<&Path>,
    found: &mut Found,
) -> fastgate_diag::Result<Gathered> {
    let project = layers::project_layer(root, file, options.running_version.as_deref(), found)?;
    let local = layers::local_layer(root, file, found);
    let (env_tree, env_faults) = env_layer(&options.env, Words::Old);
    found.faults.extend(env_faults);
    let env = Layer {
        kind: LayerKind::Env,
        file: None,
        tree: env_tree,
    };
    let (mut flags_tree, flag_faults) = flag_layer(&options.flags);
    found.faults.extend(flag_faults);
    migrate::normalize_flags(&mut flags_tree, found);
    let mut flags = Some(Layer {
        kind: LayerKind::Flags,
        file: None,
        tree: flags_tree,
    });
    let home = options.home.as_deref();
    let folder = machine::choose(
        root,
        home,
        user_home,
        [flags.as_ref(), Some(&env), local.as_ref(), project.as_ref()]
            .into_iter()
            .flatten(),
        found,
    );
    let mut layers = machine_layers(folder.as_ref(), home, found).layers;
    let globs = folder::globs(root, home, user_home);
    let direct = (project, local);
    layers.extend(project_layers(
        (root, file),
        direct,
        globs.clone(),
        user_home,
        found,
    ));
    found.old = old_layout::refusals(root, &layers, !globs.is_empty());
    let includes = layers
        .iter()
        .filter(|layer| layer.kind == LayerKind::Include)
        .filter_map(|layer| layer.file.clone())
        .collect();
    layers::check_roles(&layers, found);
    if let Some(flags_layer) = flags.as_mut() {
        // A command-line reserve has no project representation or pass-key effect.
        if let Some(entry) = flags_layer.tree.take(&["reserve"]) {
            let mut tree = Node::empty_table();
            tree.put(&["reserve"], entry);
            layers.push(Layer {
                kind: LayerKind::Reserve,
                file: None,
                tree,
            });
        }
        crate::config::keys::set::check_target_overrides(
            &mut flags_layer.tree,
            &layers,
            &mut found.faults,
        );
    }
    found.warn_of_limits();
    layers.extend([Some(env), flags].into_iter().flatten());
    // The project file stands for all its parts, so it stays even when every setting is in them.
    layers.retain(|l| l.kind == LayerKind::Project || !l.tree.is_empty_table());
    Ok(Gathered {
        layers,
        machine_folder: folder,
        includes,
        folder_globs: globs,
        made: Made::default(),
    })
}

fn machine_layers(
    folder: Option<&MachineFolder>,
    home: Option<&Path>,
    found: &mut Found,
) -> form::HomeFiles {
    let Some(folder) = folder else {
        return form::HomeFiles::none();
    };
    let is_home = home.is_some_and(|path| {
        path == folder.path
            || fastgate_base::path::canonical(path).ok().as_ref() == Some(&folder.path)
    });
    let role = if is_home {
        MachineRole::Home
    } else {
        MachineRole::Settings
    };
    let mut layers = Vec::new();
    if !is_home && let Some(home) = home {
        layers.extend(form::read_home(home, MachineRole::Reserve, found).layers);
    }
    let mut chosen = form::read_home(&folder.path, role, found);
    layers.append(&mut chosen.layers);
    chosen.layers = layers;
    chosen
}

/// The merged tree, the typed file, and the run's config.
type Resolved = (Node, ProjectFile, Config);

/// Checks each layer on its own, so an override never hides a bad value below it, then reads
/// the merged tree and resolves it for what only the whole shows: required keys, rule actions,
/// group edges and names. Every check runs on what read cleanly, so one fault never hides
/// another; a fault the whole shows about a key that already has a fault is left out, because
/// it follows from that fault. Every fault comes back once.
fn check_and_resolve(
    (layers, in_folder, new, made): (&[Layer], bool, bool, Made),
    root: &Path,
    user_home: Option<&Path>,
    mut faults: Vec<Diagnostic>,
) -> Result<Resolved, Vec<Diagnostic>> {
    for layer in layers {
        let found = check_layer(layer);
        let project = new && layer.kind == LayerKind::Project;
        let found = match project {
            true => form::written(found, &layer.tree),
            false => found,
        };
        add_new(&mut faults, found);
    }
    let mut tree = stack(layers, &mut faults);
    inherit::apply(&mut tree);
    let sink = if new {
        Sink::of_files()
    } else {
        Sink::default()
    };
    let mut project = read_project(&tree, &sink);
    if new {
        project.recipe = made.recipes;
        project.resource = made.resources;
    }
    let fresh = sink
        .into_diagnostics()
        .into_iter()
        .filter(|d| !follows(d, &faults))
        .collect();
    add_new(&mut faults, fresh);
    // A failed parse can hide the boundary declarations. Report the missing section only
    // after reading every layer successfully.
    if project.boundary.is_empty() && faults.is_empty() {
        let error = Diagnostic::error(
            &fastgate_diag::codes::config::BOUNDARY_BAD,
            format!(
                "the project has no boundary; write each one's `paths` in \
                 `.fastgate/boundaries/<name>.{}`",
                if new { "yaml" } else { "toml" }
            ),
        );
        let error = match in_folder {
            true => error,
            false => error.note(old_layout::home_note()),
        };
        let root = layers.iter().find(|layer| layer.kind == LayerKind::Project);
        faults.push(match root {
            Some(layer) => layer.tree.source.place(error, "boundary"),
            None => error,
        });
    }
    match resolve(&project, layers, root, user_home) {
        Ok(config) if faults.is_empty() => Ok((tree, project, config)),
        Ok(_) => Err(faults),
        Err(more) => {
            let fresh = more.into_iter().filter(|d| !follows(d, &faults)).collect();
            add_new(&mut faults, fresh);
            Err(faults)
        }
    }
}

/// Whether `d` is about a value that, or whose parent, already has a fault. A key names one value
/// across every file, except one of a joined list: `rule[0]` is the first rule of its own file, so
/// its key names the same value only in the same file.
fn follows(d: &Diagnostic, faults: &[Diagnostic]) -> bool {
    let Some(at) = &d.location else {
        return false;
    };
    let Some(key) = &at.key else {
        return false;
    };
    faults.iter().filter_map(|f| f.location.as_ref()).any(|f| {
        let Some(fk) = &f.key else {
            return false;
        };
        let under =
            key == fk || key.starts_with(&format!("{fk}.")) || key.starts_with(&format!("{fk}["));
        let joined = ["rule[", "skip[", "vulnerabilities.accept["];
        let joined = joined.iter().any(|list| key.starts_with(list));
        under && (!joined || f.file == at.file)
    })
}

fn check_layer(layer: &Layer) -> Vec<Diagnostic> {
    match layer.kind {
        LayerKind::Global | LayerKind::Reserve => check::global_layer(&layer.tree),
        _ => check::project_layer(&layer.tree),
    }
}

/// Adds each diagnostic not already in `all`. A fault in the top layer is found both by the
/// layer's own check and by the merged read.
fn add_new(all: &mut Vec<Diagnostic>, more: Vec<Diagnostic>) {
    for d in more {
        if !all.contains(&d) {
            all.push(d);
        }
    }
}

/// Paths in faults are relative to the project root, so the first fault names the root once,
/// and the path can be opened from any folder.
fn with_root(mut faults: Vec<Diagnostic>, root: &Path) -> Vec<Diagnostic> {
    if let Some(first) = faults.first_mut() {
        *first = first.clone().note(format!(
            "paths are relative to the project root {}",
            root.display()
        ));
    }
    faults
}

fn with_warnings(mut faults: Vec<Diagnostic>, warnings: &[Diagnostic]) -> Vec<Diagnostic> {
    faults.extend(warnings.iter().cloned());
    faults
}

/// Merges the layers into one tree. The project file and its includes first become one part, and
/// one person's local files another, where a key set twice is a fault; the other layers then stack
/// over or under them.
fn stack(layers: &[Layer], faults: &mut Vec<Diagnostic>) -> Node {
    let (mut project, mut local) = (Node::empty_table(), Node::empty_table());
    for layer in layers {
        let part = match layer.kind {
            LayerKind::Project | LayerKind::Include => &mut project,
            LayerKind::Local => &mut local,
            _ => continue,
        };
        if part.is_empty_table() {
            *part = layer.tree.clone();
        } else {
            merge(part, layer.tree.clone(), Policy::Disjoint, faults);
        }
    }
    let mut tree = Node::empty_table();
    let mut over = |top: Node| {
        if tree.is_empty_table() {
            tree = top;
        } else if !top.is_empty_table() {
            merge(&mut tree, top, Policy::Over, &mut Vec::new());
        }
    };
    for layer in layers {
        match layer.kind {
            LayerKind::Global => over(shared(&layer.tree)),
            LayerKind::Reserve => {}
            LayerKind::Project => over(std::mem::replace(&mut project, Node::empty_table())),
            LayerKind::Include => {}
            LayerKind::Local => over(std::mem::replace(&mut local, Node::empty_table())),
            LayerKind::Extra | LayerKind::Env | LayerKind::Flags => over(layer.tree.clone()),
        }
    }
    tree
}

/// The sections of the global config that project files share, without the machine's own keys.
pub(in crate::config) fn shared(global: &Node) -> Node {
    let mut out = Node::empty_table();
    if let (Some(src), Some(dst)) = (global.table(), out.table_mut()) {
        let shared = |(key, _): &(&String, _)| SHARED_SECTIONS.contains(&key.as_str());
        let kept = src.entries.iter().filter(shared);
        dst.entries
            .extend(kept.map(|(k, e)| (k.clone(), e.clone())));
    }
    for key in MACHINE_KEYS {
        out.take(&key.split('.').collect::<Vec<_>>());
    }
    if let Some(entry) = global.entry(&PASS_LIMIT) {
        out.put(&PASS_LIMIT, entry.clone());
    }
    out
}
