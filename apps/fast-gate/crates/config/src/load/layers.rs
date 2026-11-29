//! Reads each file layer: the global config, the project file and its includes, extra JSON and local TOML.

use super::discover::{present, unreadable};
use super::{EXTRA_FILE, LOCAL_FILE, Layer, LayerKind, PROJECT_FILE, include};
use crate::de::Sourced;
use crate::de::{Sink, read};
use crate::tree::{Node, Value, json_doc, toml_doc};
use fast_gate_diag::{Diagnostic, Severity, codes};
use std::path::{Path, PathBuf};

/// Faults and warnings found while reading the layers. A fault in one file never stops the
/// others from being read, so one pass reports them all.
#[derive(Default)]
pub(super) struct Found {
    pub faults: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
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

    /// The value, or `None` with its faults recorded.
    fn keep<T>(&mut self, r: Result<T, Vec<Diagnostic>>) -> Option<T> {
        r.map_err(|d| self.add(d)).ok()
    }
}

/// The global config, without the keys this version does not know, each a warning. A missing or
/// unreadable file is no layer.
pub(super) fn global_layer(file: &Path, found: &mut Found) -> Option<Layer> {
    if !found.keep(present(file).map_err(|d| vec![*d]))? {
        return None;
    }
    let tree = read_toml(Path::new(""), file, found)?;
    let tree = super::lenient::drop_unknown(tree, &mut found.warnings);
    Some(file_layer(LayerKind::Global, file, tree))
}

/// The project file and its includes, then the extra JSON and local TOML when present. A file
/// that cannot be read is left out, with its faults recorded.
pub(super) fn project_layers(root: &Path, file: &Path, found: &mut Found) -> Vec<Layer> {
    let mut layers = main_and_includes(root, file, found);
    let extra = file.with_file_name(EXTRA_FILE);
    if found.keep(present(&extra).map_err(|d| vec![*d])) == Some(true)
        && let Some(tree) = read_json(root, &extra, found)
    {
        let tree = refuse_key(tree, "the extra JSON", &mut found.faults);
        layers.push(file_layer(LayerKind::Extra, &extra, tree));
    }
    let local = file.with_file_name(LOCAL_FILE);
    if found.keep(present(&local).map_err(|d| vec![*d])) == Some(true)
        && let Some(tree) = read_toml(root, &local, found)
    {
        let tree = refuse_key(tree, "the local TOML", &mut found.faults);
        layers.push(file_layer(LayerKind::Local, &local, tree));
    }
    layers
}

/// The project file and its includes. The include globs are in the project file, so when it
/// cannot be read there is no include to read either.
fn main_and_includes(root: &Path, file: &Path, found: &mut Found) -> Vec<Layer> {
    let Some(main) = read_toml(root, file, found) else {
        return Vec::new();
    };
    // The include list is read on its own, so a fault elsewhere in `[project]` does not stop
    // the includes; the layer check reports that fault.
    let globs: Vec<Sourced<String>> = main
        .at(&["project", "include"])
        .and_then(|n| read(n, "project.include", &Sink::default()))
        .unwrap_or_default();
    let (includes, diags) = include::resolve(root, file, &globs);
    found.add(diags);
    let mut layers = vec![file_layer(LayerKind::Project, file, main)];
    for inc in includes {
        let part = read_toml(root, &inc, found).and_then(|t| part_root(t, &mut found.faults));
        if let Some(tree) = part {
            let tree = refuse_key(tree, "an included file", &mut found.faults);
            layers.push(file_layer(LayerKind::Include, &inc, tree));
        }
    }
    layers
}

fn read_json(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    let text = std::fs::read_to_string(file).map_err(|e| vec![unreadable(file, &e)]);
    let text = found.keep(text)?;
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

/// Records `project` in a part as a fault, and leaves it out, so the rest of the part still
/// merges. Only the project file itself may set it.
fn refuse_key(mut tree: Node, what: &str, faults: &mut Vec<Diagnostic>) -> Node {
    if let Value::Table(t) = &mut tree.value
        && let Some(entry) = t.entries.remove("project")
    {
        let diag = Diagnostic::error(
            &codes::config::NOT_IN_INCLUDE,
            format!("`project` is set in {what}; set it in {PROJECT_FILE}"),
        );
        faults.push(entry.key_source.place(diag, "project"));
    }
    tree
}

/// Reads and parses one TOML file. Sources name it relative to the root when it sits under it.
/// A value the tree cannot hold is recorded in `found` and left out; the rest is kept.
fn read_toml(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    let text = std::fs::read_to_string(file).map_err(|e| vec![unreadable(file, &e)]);
    let (node, faults) =
        found.keep(text.and_then(|t| toml_doc::parse_partial(&t, &shown(root, file))))?;
    found.add(faults);
    Some(node)
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(crate) fn shown(root: &Path, file: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return file.to_path_buf();
    }
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}
