//! Finds and loads a project's config from every layer, lowest first: built-in defaults, the
//! global config, the project file and its includes, `fast-gate.extra.json`, `FASTGATE_*`
//! variables and flags. Each layer is a tree with the source of every value; the layers merge
//! into one tree, and the typed config is read from that.

mod include;

use crate::build::check;
use crate::build::read::read_project;
use crate::build::resolve::{Config, resolve};
use crate::de::{Sink, read};
use crate::keys::global::{GLOBAL_FILE, SHARED_SECTIONS};
use crate::keys::options::{CONFIG_ENV, FlagValue, env_layer, flag_layer};
use crate::keys::project::{ProjectFile, ProjectSection};
use crate::tree::merge::{Policy, merge};
use crate::tree::source::Source;
use crate::tree::{Node, Table, Value};
use crate::tree::{json_doc, toml_doc};
use fast_gate_diag::{Diagnostic, Severity, codes};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The project file's name.
pub const PROJECT_FILE: &str = "fast-gate.toml";

/// The extra JSON's name, beside the project file.
pub const EXTRA_FILE: &str = "fast-gate.extra.json";

/// Where the project file is: walked up to from a folder, or named outright.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Find {
    /// The first `fast-gate.toml` in this folder or one above it.
    Upward(PathBuf),
    /// This file. Its folder is the project root.
    File(PathBuf),
}

/// Everything a load reads besides the files themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadOptions {
    pub find: Find,
    /// fast-gate's home, which holds the global config. `None` reads no global config.
    pub home: Option<PathBuf>,
    /// The `FASTGATE_*` variables.
    pub env: BTreeMap<String, String>,
    /// Option values from flags, in the order given; a later one wins.
    pub flags: Vec<FlagValue>,
}

impl LoadOptions {
    /// Options with no global config, variables or flags: the project's files alone.
    pub fn files_only(find: Find) -> Self {
        Self {
            find,
            home: None,
            env: BTreeMap::new(),
            flags: Vec::new(),
        }
    }

    /// Options from this process: `config` is `--config` when given, else `FASTGATE_CONFIG`,
    /// else a walk up from `cwd`. `home` is fast-gate's home, which the home crate locates.
    pub fn from_process(
        cwd: PathBuf,
        config: Option<PathBuf>,
        home: Option<PathBuf>,
        flags: Vec<FlagValue>,
    ) -> Self {
        let env: BTreeMap<String, String> = std::env::vars()
            .filter(|(k, _)| k.starts_with("FASTGATE_"))
            .collect();
        let find = match config.or_else(|| env.get(CONFIG_ENV).map(PathBuf::from)) {
            Some(file) => Find::File(file),
            None => Find::Upward(cwd),
        };
        Self {
            find,
            home,
            env,
            flags,
        }
    }
}

/// Which layer a tree came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerKind {
    Global,
    Project,
    Include,
    Extra,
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

/// A loaded project.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The folder that holds the project file, the root of every path in it.
    pub root: PathBuf,
    /// The project file, absolute.
    pub file: PathBuf,
    /// Every layer that set something, lowest first.
    pub layers: Vec<Layer>,
    /// All layers merged: every value in force, each with its source.
    pub tree: Node,
    /// The typed file read from `tree`, with defaults filled in.
    pub project: ProjectFile,
    pub config: Config,
    pub warnings: Vec<Diagnostic>,
}

/// Loads the project config. On failure, every diagnostic found, warnings included.
pub fn load(options: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    let (root, file) = find(&options.find).map_err(|d| vec![d])?;
    let mut warnings = Vec::new();
    let layers = gather(options, &root, &file, &mut warnings)?;
    let (tree, project, config) =
        check_and_resolve(&layers).map_err(|faults| with_warnings(faults, &warnings))?;
    Ok(Loaded {
        root,
        file,
        layers,
        tree,
        project,
        config,
        warnings,
    })
}

/// Every layer that sets something, lowest first.
fn gather(
    options: &LoadOptions,
    root: &Path,
    file: &Path,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Vec<Layer>, Vec<Diagnostic>> {
    let mut layers = Vec::new();
    if let Some(home) = &options.home {
        layers.extend(global_layer(&home.join(GLOBAL_FILE))?);
    }
    layers.extend(project_layers(root, file, warnings)?);
    layers.push(Layer {
        kind: LayerKind::Env,
        file: None,
        tree: env_layer(&options.env),
    });
    layers.push(Layer {
        kind: LayerKind::Flags,
        file: None,
        tree: flag_layer(&options.flags).map_err(|d| vec![d])?,
    });
    layers.retain(|l| !is_empty(&l.tree));
    Ok(layers)
}

/// Checks each layer on its own, so an override never hides a bad value below it, then reads
/// the merged tree for what only the whole shows: required keys and names. A faulty entry is
/// left out of the read, so resolving it would report false faults; only a clean read is
/// resolved. Every fault comes back once.
fn check_and_resolve(layers: &[Layer]) -> Result<(Node, ProjectFile, Config), Vec<Diagnostic>> {
    let mut faults: Vec<Diagnostic> = layers.iter().flat_map(check_layer).collect();
    let tree = stack(layers, &mut faults);
    let sink = Sink::default();
    let project = read_project(&tree, &sink);
    let read_faults = sink.into_diagnostics();
    let resolved = if read_faults.is_empty() {
        resolve(&project)
    } else {
        Err(read_faults)
    };
    match resolved {
        Ok(config) if faults.is_empty() => Ok((tree, project, config)),
        Ok(_) => Err(faults),
        Err(more) => {
            add_new(&mut faults, more);
            Err(faults)
        }
    }
}

fn check_layer(layer: &Layer) -> Vec<Diagnostic> {
    match layer.kind {
        LayerKind::Global => check::global_layer(&layer.tree),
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

fn with_warnings(mut faults: Vec<Diagnostic>, warnings: &[Diagnostic]) -> Vec<Diagnostic> {
    faults.extend(warnings.iter().cloned());
    faults
}

/// Merges the layers into one tree. The project file and its includes first become one part,
/// where a key set twice is a fault; the other layers then stack over or under it.
fn stack(layers: &[Layer], faults: &mut Vec<Diagnostic>) -> Node {
    let mut project = empty_table();
    for layer in layers {
        if matches!(layer.kind, LayerKind::Project | LayerKind::Include) {
            merge(&mut project, layer.tree.clone(), Policy::Disjoint, faults);
        }
    }
    let mut tree = empty_table();
    let mut over = |top: Node| merge(&mut tree, top, Policy::Over, &mut Vec::new());
    for layer in layers {
        match layer.kind {
            LayerKind::Global => over(shared(&layer.tree)),
            LayerKind::Project => over(project.clone()),
            LayerKind::Include => {}
            LayerKind::Extra | LayerKind::Env | LayerKind::Flags => over(layer.tree.clone()),
        }
    }
    tree
}

/// The project file and its root.
pub fn find(how: &Find) -> Result<(PathBuf, PathBuf), Diagnostic> {
    match how {
        Find::File(file) => {
            let file = std::path::absolute(file).map_err(|e| unreadable(file, &e))?;
            if !file.is_file() {
                return Err(Diagnostic::error(
                    &codes::config::NOT_FOUND,
                    format!("{} is not a file", file.display()),
                ));
            }
            let root = file.parent().map(Path::to_path_buf).unwrap_or_default();
            Ok((root, file))
        }
        Find::Upward(start) => {
            let start = std::path::absolute(start).map_err(|e| unreadable(start, &e))?;
            upward(&start)
        }
    }
}

/// The first project file in `start` or a folder above it, stopping at the nearest checkout
/// root: a folder that holds `.git`, as a folder or as a worktree's file. A parent checkout's
/// config is another project's, so the walk never crosses into it.
fn upward(start: &Path) -> Result<(PathBuf, PathBuf), Diagnostic> {
    for dir in start.ancestors() {
        let file = dir.join(PROJECT_FILE);
        if present(&file)? {
            return Ok((dir.to_path_buf(), file));
        }
        if present(&dir.join(".git"))? {
            return Err(Diagnostic::error(
                &codes::config::NOT_FOUND,
                format!(
                    "no {PROJECT_FILE} between {} and its checkout root {}",
                    start.display(),
                    dir.display()
                ),
            ));
        }
    }
    Err(Diagnostic::error(
        &codes::config::NOT_FOUND,
        format!(
            "no {PROJECT_FILE} in {} or any folder above it",
            start.display()
        ),
    ))
}

/// The global config. A missing file is no layer.
fn global_layer(file: &Path) -> Result<Option<Layer>, Vec<Diagnostic>> {
    if !present(file).map_err(|d| vec![d])? {
        return Ok(None);
    }
    let tree = read_toml(Path::new(""), file).map_err(|d| vec![d])?;
    Ok(Some(Layer {
        kind: LayerKind::Global,
        file: Some(file.to_path_buf()),
        tree,
    }))
}

/// The project file, its includes in merge order, and the extra JSON when there is one.
fn project_layers(
    root: &Path,
    file: &Path,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Vec<Layer>, Vec<Diagnostic>> {
    let main = read_toml(root, file).map_err(|d| vec![d])?;
    let sink = Sink::default();
    let section: ProjectSection = main
        .at(&["project"])
        .and_then(|n| read(n, "project", &sink))
        .unwrap_or_default();
    fail_if_any(sink.into_diagnostics(), warnings)?;
    let (includes, include_warnings) = include::resolve(root, file, &section.include)?;
    warnings.extend(include_warnings);
    let mut layers = vec![file_layer(LayerKind::Project, file, main)];
    let mut faults = Vec::new();
    for inc in includes {
        let tree = read_toml(root, &inc).map_err(|d| vec![d])?;
        refuse_key(&tree, &["project"], "an included file", &mut faults);
        layers.push(file_layer(LayerKind::Include, &inc, tree));
    }
    let extra = file.with_file_name(EXTRA_FILE);
    if present(&extra).map_err(|d| vec![d])? {
        let text = std::fs::read_to_string(&extra).map_err(|e| vec![unreadable(&extra, &e)])?;
        let tree = json_doc::parse(&text, &shown(root, &extra)).map_err(|d| vec![d])?;
        let tree = extra_root(tree).map_err(|d| vec![d])?;
        refuse_key(
            &tree,
            &["project", "include"],
            "the extra JSON",
            &mut faults,
        );
        layers.push(file_layer(LayerKind::Extra, &extra, tree));
    }
    fail_if_any(faults, warnings)?;
    Ok(layers)
}

fn file_layer(kind: LayerKind, file: &Path, tree: Node) -> Layer {
    Layer {
        kind,
        file: Some(file.to_path_buf()),
        tree,
    }
}

/// The extra JSON's top value must be an object, checked before any merge, because anything
/// else would replace the whole config. A top-level `$schema` string, for editors, is dropped.
fn extra_root(mut tree: Node) -> Result<Node, Diagnostic> {
    let Value::Table(table) = &mut tree.value else {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            format!(
                "{EXTRA_FILE} must hold one JSON object, not {}",
                tree.value.kind()
            ),
        );
        return Err(match tree.source.location("") {
            Some(loc) => diag.at(loc),
            None => diag,
        });
    };
    if let Some(entry) = table.entries.remove("$schema")
        && !matches!(entry.node.value, Value::String(_))
    {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            "`$schema`: expected a string, the schema's URL or path",
        );
        return Err(match entry.node.source.location("$schema") {
            Some(loc) => diag.at(loc),
            None => diag,
        });
    }
    Ok(tree)
}

/// Whether an optional file is there. Only a file known to be absent is absent: a lookup that
/// fails for any other reason is an error, because a layer that is silently skipped changes
/// the config.
fn present(file: &Path) -> Result<bool, Diagnostic> {
    match std::fs::metadata(file) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(unreadable(file, &e)),
    }
}

/// Fails on a key only the project file itself may set.
fn refuse_key(tree: &Node, path: &[&str], what: &str, faults: &mut Vec<Diagnostic>) {
    if let Some(node) = tree.at(path) {
        let key = path.join(".");
        let diag = Diagnostic::error(
            &codes::config::NOT_IN_INCLUDE,
            format!("`{key}` is set in {what}; set it in {PROJECT_FILE}"),
        );
        faults.push(match node.source.location(&key) {
            Some(loc) => diag.at(loc),
            None => diag,
        });
    }
}

/// The sections of the global config that project files share.
fn shared(global: &Node) -> Node {
    let mut out = empty_table();
    if let (Value::Table(src), Value::Table(dst)) = (&global.value, &mut out.value) {
        for (k, e) in &src.entries {
            if SHARED_SECTIONS.contains(&k.as_str()) {
                dst.entries.insert(k.clone(), e.clone());
            }
        }
    }
    out
}

fn empty_table() -> Node {
    Node::new(Value::Table(Table::default()), Source::Default)
}

fn is_empty(tree: &Node) -> bool {
    matches!(&tree.value, Value::Table(t) if t.entries.is_empty())
}

/// Errs with `faults` and the warnings so far, when there is any fault.
fn fail_if_any(faults: Vec<Diagnostic>, warnings: &[Diagnostic]) -> Result<(), Vec<Diagnostic>> {
    if faults.iter().any(|d| d.severity == Severity::Error) {
        let mut all = faults;
        all.extend(warnings.iter().cloned());
        return Err(all);
    }
    Ok(())
}

/// Reads and parses one TOML file. Sources name it relative to the root when it sits under it.
pub(crate) fn read_toml(root: &Path, file: &Path) -> Result<Node, Diagnostic> {
    let text = std::fs::read_to_string(file).map_err(|e| unreadable(file, &e))?;
    toml_doc::parse(&text, &shown(root, file))
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(crate) fn shown(root: &Path, file: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return file.to_path_buf();
    }
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}

fn unreadable(file: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::error(
        &codes::config::UNREADABLE,
        format!("{} could not be read: {e}", file.display()),
    )
}
