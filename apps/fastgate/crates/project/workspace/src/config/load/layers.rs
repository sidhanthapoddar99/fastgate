//! Reads each file layer: the global config, the project file and its includes, extra JSON and local TOML.

use super::discover::{present, unreadable};
use super::{ConfigFile, EXTRA_FILE, LOCAL_FILE, Layer, LayerKind, PROJECT_FILE, include};
use crate::config::CONFIG_DIR;
use crate::config::de::Sourced;
use crate::config::de::{Sink, read};
use crate::config::keys::global::GLOBAL_KEYS;
use crate::config::keys::project::PROJECT_KEYS;
use crate::config::tree::{Node, Value, json_doc, toml_doc};
use fastgate_diag::{Diagnostic, Severity, codes};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Faults and warnings found while reading the layers. A fault in one file never stops the
/// others from being read, so one pass reports them all.
#[derive(Default)]
pub(super) struct Found {
    pub faults: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub files: BTreeMap<PathBuf, ConfigFile>,
    /// What each consulted file held: its text, or `None` when it was absent.
    pub contents: BTreeMap<PathBuf, Option<String>>,
    /// Each `.git` the upward walk found absent.
    pub boundaries: Vec<PathBuf>,
    pub include_globs: Option<include::IncludeGlobs>,
}

impl Found {
    /// Sorts diagnostics by severity.
    fn add(&mut self, diags: Vec<Diagnostic>) {
        for d in diags {
            if d.severity == Severity::Warning {
                self.warnings.push(d);
            } else {
                self.faults.push(d);
            }
        }
    }

    fn optional_present(&mut self, file: &Path) -> Option<bool> {
        self.files.insert(file.to_owned(), ConfigFile::Optional);
        let present = self.keep(present(file).map_err(|d| vec![*d]))?;
        if !present {
            self.absent(file);
        }
        Some(present)
    }

    /// Records a consulted file that is not there.
    pub(super) fn absent(&mut self, file: &Path) {
        self.contents.insert(file.to_owned(), None);
    }

    /// Records the text read from a consulted file.
    fn read(&mut self, file: &Path, text: io::Result<String>) -> Option<String> {
        let text = self.keep(text.map_err(|e| vec![unreadable(file, &e)]))?;
        self.contents.insert(file.to_owned(), Some(text.clone()));
        Some(text)
    }

    /// The value, or `None` with its faults recorded.
    fn keep<T>(&mut self, r: Result<T, Vec<Diagnostic>>) -> Option<T> {
        r.map_err(|d| self.add(d)).ok()
    }
}

/// Which parts this file is allowed to supply.
pub(super) enum MachineRole {
    Home,
    Settings,
    Reserve,
}

/// Read the chosen settings or the home reserve, dropping a moved file's reserve.
pub(super) fn global_layer(file: &Path, role: MachineRole, found: &mut Found) -> Option<Layer> {
    if !found.optional_present(file)? {
        return None;
    }
    let mut tree = read_toml(Path::new(""), file, found)?;
    // Project exclusions and global retention use separate [cache] tables.
    for key in PROJECT_KEYS.iter().filter(|key| !GLOBAL_KEYS.contains(key)) {
        refuse(&mut tree, key, "the machine settings", found);
    }
    if matches!(role, MachineRole::Settings)
        && let Value::Table(table) = &mut tree.value
        && let Some(reserve) = table.entries.remove("reserve")
    {
        let warning = Diagnostic::warning(
            &codes::config::MOVED_RESERVE,
            "the reserve is read from the fastgate home",
        );
        found
            .warnings
            .push(reserve.key_source.place(warning, "reserve"));
    }
    let mut tree = super::lenient::drop_unknown(tree, &mut found.warnings);
    let kind = if matches!(role, MachineRole::Reserve) {
        if let Value::Table(table) = &mut tree.value {
            table.entries.retain(|key, _| key == "reserve");
        }
        LayerKind::Reserve
    } else {
        LayerKind::Global
    };
    Some(file_layer(kind, file, tree))
}

/// The project file and its includes, then the extra JSON and local TOML when present. A file
/// that cannot be read is left out, with its faults recorded.
pub(super) fn project_layers(
    root: &Path,
    file: &Path,
    project: Option<Layer>,
    local: Option<Layer>,
    home: Option<&Path>,
    found: &mut Found,
) -> Vec<Layer> {
    let mut layers = main_and_includes(root, file, project, home, found);
    let extra = file.with_file_name(EXTRA_FILE);
    if found.optional_present(&extra) == Some(true)
        && let Some(tree) = read_json(root, &extra, found)
    {
        let mut tree = tree;
        refuse(&mut tree, "project", "the extra JSON", found);
        refuse(&mut tree, "share", "the extra JSON", found);
        refuse(&mut tree, CONFIG_DIR.key, "the extra JSON", found);
        layers.push(file_layer(LayerKind::Extra, &extra, tree));
    }
    layers.extend(local);
    layers
}

pub(super) fn project_layer(root: &Path, file: &Path, found: &mut Found) -> Option<Layer> {
    let tree = read_toml(root, file, found)?;
    Some(file_layer(LayerKind::Project, file, tree))
}

pub(super) fn local_layer(root: &Path, file: &Path, found: &mut Found) -> Option<Layer> {
    let local = file.with_file_name(LOCAL_FILE);
    if !found.optional_present(&local)? {
        return None;
    }
    let mut tree = read_toml(root, &local, found)?;
    refuse(&mut tree, "project", "the local TOML", found);
    Some(file_layer(LayerKind::Local, &local, tree))
}

/// The project file and its includes. The include globs are in the project file, so when it
/// cannot be read there is no include to read either.
fn main_and_includes(
    root: &Path,
    file: &Path,
    project: Option<Layer>,
    home: Option<&Path>,
    found: &mut Found,
) -> Vec<Layer> {
    let Some(main) = project else {
        return Vec::new();
    };
    // The include list is read on its own, so a fault elsewhere in `[project]` does not stop
    // the includes; the layer check reports that fault.
    let globs: Vec<Sourced<String>> = main
        .tree
        .at(&["project", "include"])
        .and_then(|n| read(n, "project.include", &Sink::default()))
        .unwrap_or_default();
    let (includes, diags, include_globs) = include::resolve(root, file, &globs, home);
    found.include_globs = include_globs;
    found.add(diags);
    let mut layers = vec![main];
    for inc in includes {
        let part = read_toml(root, &inc, found).and_then(|t| part_root(t, &mut found.faults));
        if let Some(mut tree) = part {
            refuse(&mut tree, "project", "an included file", found);
            refuse(&mut tree, "share", "an included file", found);
            refuse(&mut tree, CONFIG_DIR.key, "an included file", found);
            layers.push(file_layer(LayerKind::Include, &inc, tree));
        }
    }
    layers
}

fn read_json(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    let text = found.read(file, read_regular(file))?;
    let tree = found.keep(json_doc::parse(&text, &shown(root, file)).map_err(|d| vec![*d]))?;
    part_root(tree, &mut found.faults)
}

fn file_layer(kind: LayerKind, file: &Path, tree: Node) -> Layer {
    Layer {
        kind,
        file: Some(file.to_path_buf()),
        tree,
    }
}

/// A part's top value, an include's or the extra JSON's, must be a table, checked before any
/// merge, because anything else would replace the whole config; such a part is left out. A
/// top-level `$schema`, for editors, is dropped; one that is not a string is a fault, and the
/// rest of the part still merges.
fn part_root(mut tree: Node, faults: &mut Vec<Diagnostic>) -> Option<Node> {
    let Value::Table(table) = &mut tree.value else {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            format!(
                "{EXTRA_FILE} must hold one JSON object, not {}",
                tree.value.kind()
            ),
        );
        faults.push(tree.source.place(diag, ""));
        return None;
    };
    if let Some(entry) = table.entries.remove("$schema")
        && !matches!(entry.node.value, Value::String(_))
    {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            "`$schema`: expected a string, the schema's URL or path",
        );
        faults.push(entry.node.source.place(diag, "$schema"));
    }
    Some(tree)
}

/// Reject a key whose meaning depends on the file's role before lenient filtering or merge.
fn refuse(tree: &mut Node, key: &str, what: &str, found: &mut Found) {
    if let Value::Table(t) = &mut tree.value
        && let Some(entry) = t.entries.remove(key)
    {
        let place = match key {
            "share" | "config-dir" => format!("{PROJECT_FILE} or {LOCAL_FILE}"),
            _ => PROJECT_FILE.to_owned(),
        };
        let diag = Diagnostic::error(
            &codes::config::NOT_IN_INCLUDE,
            format!("`{key}` is set in {what}; set it in {place}"),
        );
        found.faults.push(entry.key_source.place(diag, key));
    }
}

/// Reads and parses one TOML file. Sources name it relative to the root when it sits under it.
/// A value the tree cannot hold is recorded in `found` and left out; the rest is kept.
fn read_toml(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    let text = found.read(file, read_regular(file))?;
    let (node, faults) = found.keep(toml_doc::parse_partial(&text, &shown(root, file)))?;
    found.add(faults);
    Some(node)
}

/// Open without waiting for a FIFO producer, then inspect the descriptor actually read.
pub(super) fn read_regular(path: &Path) -> io::Result<String> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("a regular configuration file is required"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(in crate::config) fn shown(root: &Path, file: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return file.to_path_buf();
    }
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}

/// Every physical config file may play only one role, including when two names are hard links.
pub(super) fn check_roles(layers: &[Layer], found: &mut Found) {
    use std::collections::BTreeMap;

    let mut seen = BTreeMap::new();
    for file in layers.iter().filter_map(|layer| layer.file.as_deref()) {
        let Some(identity) = found.keep(
            fastgate_base::fs::file::id_following(file)
                .map_err(|error| vec![unreadable(file, &error)]),
        ) else {
            continue;
        };
        if let Some(other) = seen.insert(identity, file) {
            let diagnostic = Diagnostic::error(
                &codes::config::MULTIPLE_FILE_ROLES,
                format!(
                    "{} and {} name the same file",
                    other.display(),
                    file.display()
                ),
            )
            .at(fastgate_diag::Location::file(file));
            found.faults.push(diagnostic);
        }
    }
}
