//! Reads each file layer: the global config, the project file, its includes and the extra JSON.

use super::discover::{present, unreadable};
use super::{EXTRA_FILE, Layer, LayerKind, PROJECT_FILE, include};
use crate::de::{Sink, read};
use crate::keys::project::ProjectSection;
use crate::tree::{Node, Value, json_doc, toml_doc};
use fast_gate_diag::{Diagnostic, Severity, codes};
use std::path::{Path, PathBuf};

/// The global config. A missing file is no layer.
pub(super) fn global_layer(file: &Path) -> Result<Option<Layer>, Vec<Diagnostic>> {
    if !present(file).map_err(|d| vec![d])? {
        return Ok(None);
    }
    let tree = read_toml(Path::new(""), file)?;
    Ok(Some(Layer {
        kind: LayerKind::Global,
        file: Some(file.to_path_buf()),
        tree,
    }))
}

/// The project file, its includes in merge order, and the extra JSON when there is one.
pub(super) fn project_layers(
    root: &Path,
    file: &Path,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Vec<Layer>, Vec<Diagnostic>> {
    let main = read_toml(root, file)?;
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
        let tree = read_toml(root, &inc)?;
        let tree = part_root(tree).map_err(|d| vec![d])?;
        refuse_key(&tree, &["project"], "an included file", &mut faults);
        layers.push(file_layer(LayerKind::Include, &inc, tree));
    }
    let extra = file.with_file_name(EXTRA_FILE);
    if present(&extra).map_err(|d| vec![d])? {
        let text = std::fs::read_to_string(&extra).map_err(|e| vec![unreadable(&extra, &e)])?;
        let tree = json_doc::parse(&text, &shown(root, &extra)).map_err(|d| vec![d])?;
        let tree = part_root(tree).map_err(|d| vec![d])?;
        refuse_key(&tree, &["project"], "the extra JSON", &mut faults);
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

/// A part's top value, an include's or the extra JSON's, must be a table, checked before any
/// merge, because anything else would replace the whole config. A top-level `$schema` string,
/// for editors, is dropped.
fn part_root(mut tree: Node) -> Result<Node, Diagnostic> {
    let Value::Table(table) = &mut tree.value else {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            format!(
                "{EXTRA_FILE} must hold one JSON object, not {}",
                tree.value.kind()
            ),
        );
        return Err(tree.source.place(diag, ""));
    };
    if let Some(entry) = table.entries.remove("$schema")
        && !matches!(entry.node.value, Value::String(_))
    {
        let diag = Diagnostic::error(
            &codes::config::WRONG_TYPE,
            "`$schema`: expected a string, the schema's URL or path",
        );
        return Err(entry.node.source.place(diag, "$schema"));
    }
    Ok(tree)
}

/// Fails on a key only the project file itself may set.
fn refuse_key(tree: &Node, path: &[&str], what: &str, faults: &mut Vec<Diagnostic>) {
    if let Some(node) = tree.at(path) {
        let key = path.join(".");
        let diag = Diagnostic::error(
            &codes::config::NOT_IN_INCLUDE,
            format!("`{key}` is set in {what}; set it in {PROJECT_FILE}"),
        );
        faults.push(node.source.place(diag, &key));
    }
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
pub(crate) fn read_toml(root: &Path, file: &Path) -> Result<Node, Vec<Diagnostic>> {
    let text = std::fs::read_to_string(file).map_err(|e| vec![unreadable(file, &e)])?;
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
