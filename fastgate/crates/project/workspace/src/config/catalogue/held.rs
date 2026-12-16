//! A key's value in each layer that sets it, the one in force first.

use super::kind::toml_text;
use super::{Held, Kind, Origin, Places};
use crate::config::load::{self, LayerKind, settings_file};
use crate::config::tree::Node;
use crate::config::tree::source::Source;
use serde_json::Value as Json;

/// The value at `path` in every layer that sets it, highest first, as the merge ranks them.
pub(super) fn values(
    layers: &[load::Layer],
    places: &Places,
    path: &[&str],
    kind: &Kind,
) -> Vec<Held> {
    layers
        .iter()
        .rev()
        .filter_map(|layer| Some((layer, layer.tree.at(path)?)))
        .map(|(layer, node)| Held {
            value: written(layer, places, path).unwrap_or_else(|| shown(node, path, kind)),
            origin: origin(layer, places, &node.source),
            file: place(layer, &node.source),
        })
        .collect()
}

/// A boundary's list as its settings file writes it, one pattern per line, when the value comes
/// from that file. The loader turns each line into globs; a person edits the lines.
fn written(layer: &load::Layer, places: &Places, path: &[&str]) -> Option<String> {
    let ["boundary", _, key] = path else {
        return None;
    };
    let file = layer.file.as_deref()?;
    places.boundary_of(file)?;
    if !settings_file::LISTS.contains(key) {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let lines = settings_file::write::lines_of(&text, key)?;
    let items: Vec<Json> = lines.into_iter().map(Json::String).collect();
    Some(toml_text(&Json::Array(items)))
}

/// Where a layer's value comes from: one of the three files a person edits, another file, a
/// variable or a flag.
fn origin(layer: &load::Layer, places: &Places, source: &Source) -> Origin {
    match (&layer.kind, source) {
        (LayerKind::Env, Source::Env { var }) => Origin::Env(var.clone()),
        (LayerKind::Flags, Source::Flag { flag }) => Origin::Flag(flag.clone()),
        (LayerKind::Env | LayerKind::Flags, _) => Origin::Other,
        _ => layer
            .file
            .as_deref()
            .and_then(|file| places.layer_of(file))
            .map_or(Origin::Other, Origin::Layer),
    }
}

/// `path:line` of a value written in a file; empty for any other.
fn place(layer: &load::Layer, source: &Source) -> String {
    match (&layer.file, source) {
        (Some(file), Source::File { line, .. }) => format!("{}:{line}", file.display()),
        _ => String::new(),
    }
}

/// The value as TOML writes it, a secret masked, and a list of tables as its count, because
/// such a list is edited in its file.
fn shown(node: &Node, path: &[&str], kind: &Kind) -> String {
    let value = node.to_json();
    if let (Kind::Other, Json::Array(items)) = (kind, &value) {
        return format!("{} entries", items.len());
    }
    let secret = matches!(path, [.., "env", name] if fastgate_base::secret::is_secret_name(name));
    if secret {
        return format!("{:?}", fastgate_base::secret::MASK);
    }
    toml_text(&masked(value))
}

/// Every URL password in the value's text hidden.
fn masked(value: Json) -> Json {
    match value {
        Json::String(text) => {
            let mut passwords: Vec<&str> = crate::config::secret::url_passwords(&text).collect();
            if passwords.is_empty() {
                return Json::String(text);
            }
            passwords.sort_unstable_by_key(|p| std::cmp::Reverse(p.len()));
            Json::String(crate::config::secret::mask_values(&text, &passwords))
        }
        Json::Array(items) => Json::Array(items.into_iter().map(masked).collect()),
        other => other,
    }
}
