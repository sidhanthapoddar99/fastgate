//! Reads each file layer: the global config, the project file, its includes and the extra JSON.

use super::discover::{present, unreadable};
use super::{EXTRA_FILE, Layer, LayerKind, PROJECT_FILE, include};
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

/// The global config. A missing or unreadable file is no layer.
pub(super) fn global_layer(file: &Path, found: &mut Found) -> Option<Layer> {
    if !found.keep(present(file).map_err(|d| vec![*d]))? {
        return None;
    }
    let tree = read_toml(Path::new(""), file, found)?;
    Some(file_layer(LayerKind::Global, file, tree))
}

/// The project file, its includes in merge order, and the extra JSON when there is one. A file
/// that cannot be read is left out, and its faults are recorded.
pub(super) fn project_layers(root: &Path, file: &Path, found: &mut Found) -> Vec<Layer> {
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
        let part = read_toml(root, &inc, found).map(part_root);
        if let Some(tree) = part.and_then(|p| found.keep(p.map_err(|d| vec![*d]))) {
            let tree = refuse_key(tree, "an included file", &mut found.faults);
            layers.push(file_layer(LayerKind::Include, &inc, tree));
        }
    }
    let extra = file.with_file_name(EXTRA_FILE);
    if found.keep(present(&extra).map_err(|d| vec![*d])) == Some(true)
        && let Some(tree) = found.keep(read_json(root, &extra))
    {
        let tree = refuse_key(tree, "the extra JSON", &mut found.faults);
        layers.push(file_layer(LayerKind::Extra, &extra, tree));
    }
    layers
}

fn read_json(root: &Path, file: &Path) -> Result<Node, Vec<Diagnostic>> {
    let text = std::fs::read_to_string(file).map_err(|e| vec![unreadable(file, &e)])?;
    let tree = json_doc::parse(&text, &shown(root, file)).map_err(|d| vec![*d])?;
    part_root(tree).map_err(|d| vec![*d])
}

fn file_layer(kind: LayerKind, file: &Path, tree: Node) -> Layer {
    Layer {
        kind,
        file: Some(file.to_path_buf()),
        tree,
    }
}

/// A part's top value, an include's or the extra JSON's, must be a table, checked before any
/// merge, because anything else would replace the whole config. A top-level `$schema` string,
/// for editors, is dropped.
fn part_root(mut tree: Node) -> fast_gate_diag::Result<Node> {
    let Value::Table(table) = &mut tree.value else {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            format!(
                "{EXTRA_FILE} must hold one JSON object, not {}",
                tree.value.kind()
            ),
        );
        return Err(tree.source.place(diag, "").into());
    };
    if let Some(entry) = table.entries.remove("$schema")
        && !matches!(entry.node.value, Value::String(_))
    {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            "`$schema`: expected a string, the schema's URL or path",
        );
        return Err(entry.node.source.place(diag, "$schema").into());
    }
    Ok(tree)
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
