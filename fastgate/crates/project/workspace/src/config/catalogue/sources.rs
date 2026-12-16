//! The project's config files besides the three a person edits by key: includes, the files of
//! `.fastgate/`, boundary settings files and `fastgate.extra.json`. They come from the layers
//! the loader already read, so no file is read again.

use super::{Layer, Places};
use crate::config::load::folder::Part;
use crate::config::load::{self, LayerKind};
use crate::config::tree::{Node, Value};
use std::path::{Path, PathBuf};

/// One config file other than a layer's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Absolute.
    pub file: PathBuf,
    /// What it is: `include`, `target file`, `skip list`, `boundary settings`, `extra JSON` or
    /// `local file`.
    pub role: &'static str,
    /// Project for the committed files, Local for a person's own.
    pub layer: Layer,
    /// The dotted keys it sets, three levels deep at most: `test.budget`, `target.web.runner`.
    pub keys: Vec<String>,
}

/// Deepest key listed: a table's key, a named entry, and its setting.
const DEPTH: usize = 3;

/// Every other config file of the loaded `layers`, once each, in the order the loader read them.
pub(super) fn sources(layers: &[load::Layer], places: &Places) -> Vec<Source> {
    let own: Vec<PathBuf> = places.files().into_iter().map(|(_, f)| f).collect();
    let mut found: Vec<Source> = Vec::new();
    for layer in layers {
        let Some(file) = layer
            .file
            .as_deref()
            .filter(|f| !own.iter().any(|o| o == f))
        else {
            continue;
        };
        let Some((role, kind)) = role(layer, file, places) else {
            continue;
        };
        let keys = keys(&layer.tree);
        match found.iter_mut().find(|s| s.file == file) {
            Some(known) => {
                for key in keys {
                    if !known.keys.contains(&key) {
                        known.keys.push(key);
                    }
                }
            }
            None => found.push(Source {
                file: file.to_path_buf(),
                role,
                layer: kind,
                keys,
            }),
        }
    }
    found
}

/// What `file` is and whose, or `None` for a layer that is not a project's file.
fn role(layer: &load::Layer, file: &Path, places: &Places) -> Option<(&'static str, Layer)> {
    if places.boundary_of(file).is_some() {
        return Some(("boundary settings", Layer::Project));
    }
    let part = places.root.as_deref().and_then(|root| Part::of(root, file));
    match (&layer.kind, part) {
        (_, Some(Part::Targets)) => Some(("target file", Layer::Project)),
        (_, Some(Part::Skips)) => Some(("skip list", Layer::Project)),
        (_, Some(Part::Local)) | (LayerKind::Local, None) => Some(("local file", Layer::Local)),
        (LayerKind::Extra, None) => Some(("extra JSON", Layer::Project)),
        (LayerKind::Include, None) => Some(("include", Layer::Project)),
        _ => None,
    }
}

/// The dotted keys a tree sets, down to [`DEPTH`]; a deeper table is named by its path.
fn keys(tree: &Node) -> Vec<String> {
    let mut out = Vec::new();
    walk(tree, &mut Vec::new(), &mut out);
    out
}

fn walk(node: &Node, path: &mut Vec<String>, out: &mut Vec<String>) {
    let table = match &node.value {
        Value::Table(table) if path.len() < DEPTH => table,
        _ => {
            if !path.is_empty() {
                out.push(path.join("."));
            }
            return;
        }
    };
    for (name, entry) in &table.entries {
        path.push(name.clone());
        walk(&entry.node, path, out);
        path.pop();
    }
}
