//! Finds and loads a project's config from every layer, lowest first: built-in defaults, the
//! global config, the project file and its includes, `fast-gate.extra.json`, `FASTGATE_*`
//! variables and flags. Each layer is a tree with the source of every value; the layers merge
//! into one tree, and the typed config is read from that.

mod discover;
mod include;
mod layers;
pub mod process;

pub use discover::find;
use layers::{global_layer, project_layers};

use crate::build::check;
use crate::build::read::read_project;
use crate::build::resolve::{Config, resolve};
use crate::de::Sink;
use crate::keys::global::{GLOBAL_FILE, SHARED_SECTIONS};
use crate::keys::options::{FlagValue, env_layer, flag_layer};
use crate::keys::project::ProjectFile;
use crate::tree::merge::{Policy, merge};
use crate::tree::source::Source;
use crate::tree::{Node, Table, Value};
use fast_gate_diag::Diagnostic;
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
