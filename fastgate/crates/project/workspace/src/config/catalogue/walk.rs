//! Every key the schemas name, each table of names opened at the names the layers hold.

use super::kind::{self, Alt};
use super::{Entry, Kind, Layer, Places, held};
use crate::config::load::{self, roles};
use crate::config::tree::join_key;
use crate::config::view::explain::{resolve, unwrap};
use crate::config::view::schema;
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, BTreeSet};

type Defs<'a> = Option<&'a Map<String, Json>>;

/// One key the schema names, at real names.
#[derive(Debug, Clone)]
pub(in crate::config) struct Leaf {
    pub(in crate::config) path: Vec<String>,
    pub(super) about: String,
    pub(super) alts: Vec<Alt>,
    pub(super) kind: Kind,
    pub(super) default: Option<String>,
}

/// The project's keys then the machine's own, each once, with its value in every layer.
/// `in_project`: a project loaded, so its keys are listed beside the machine's.
pub(super) fn entries(layers: &[load::Layer], places: &Places, in_project: bool) -> Vec<Entry> {
    let names = |path: &[String]| names_at(layers, path);
    let global = schema::global();
    let mut leaves: BTreeMap<Vec<String>, Leaf> = BTreeMap::new();
    if in_project {
        let project = schema::merged();
        for leaf in leaves_of(&project, &names) {
            leaves.insert(leaf.path.clone(), leaf);
        }
    }
    let global_paths: BTreeSet<Vec<String>> = leaves_of(&global, &names)
        .into_iter()
        .map(|leaf| {
            let path = leaf.path.clone();
            leaves.entry(path.clone()).or_insert(leaf);
            path
        })
        .collect();
    let in_global = |path: &[String]| global_paths.contains(path);
    let mut out: Vec<Entry> = leaves
        .into_values()
        .map(|leaf| entry(leaf, layers, places, &in_global))
        .collect();
    out.retain(|e| in_project || !e.layers.is_empty());
    out
}

fn entry(
    leaf: Leaf,
    layers: &[load::Layer],
    places: &Places,
    in_global: &dyn Fn(&[String]) -> bool,
) -> Entry {
    let path: Vec<&str> = leaf.path.iter().map(String::as_str).collect();
    let set = held::values(layers, places, &path, &leaf.kind);
    Entry {
        key: dotted(&leaf.path),
        group: group(&leaf.path),
        about: leaf.about,
        kind: leaf.kind,
        default: leaf.default,
        layers: layers_of(&path, in_global(&leaf.path)),
        set,
        note: note(&path),
    }
}

/// The layers whose own file may hold the key: the global file when its schema names the key,
/// and each file the load would not refuse it in.
pub(super) fn layers_of(path: &[&str], in_global_schema: bool) -> Vec<Layer> {
    let allowed = |layer: &Layer| {
        let named = *layer != Layer::Global || in_global_schema;
        let shared = *layer == Layer::Project || !project_only(path);
        named && shared && roles::refusal(&layer.kind(), path).is_none()
    };
    Layer::ALL.into_iter().filter(allowed).collect()
}

/// The settings every boundary takes, in `[boundaries]`: they decide what every boundary's passes
/// cover, so everyone who works on the project shares them, and no one keeps their own.
pub(super) fn project_only(path: &[&str]) -> bool {
    path.first() == Some(&"boundaries")
}

/// Keys that decide what a pass covers: fastgate keeps a pass only while the file that sets one
/// is committed in the project, so a person learns it before changing them here.
fn note(path: &[&str]) -> Option<String> {
    let scopes = matches!(
        path.first(),
        Some(&("boundary" | "boundaries" | "include" | "ignore"))
    );
    let assigns = matches!(path, ["target", _, "boundary" | "reads" | "rewrites"]);
    let excludes = path == ["cache", "exclude"];
    (scopes || assigns || excludes).then(|| {
        "fastgate keeps passes only while the file that sets this is committed, so a value in \
         fastgate.local.toml keeps none."
            .to_owned()
    })
}

/// `target`, `web`, `timeout` as `target.web.timeout`, a name with a dot in it quoted.
pub(super) fn dotted(path: &[String]) -> String {
    path.iter()
        .fold(String::new(), |acc, step| join_key(&acc, step))
}

fn group(path: &[String]) -> String {
    match path.split_last() {
        Some((_, [])) | None => "top level".to_owned(),
        Some((_, above)) => above.join(" "),
    }
}

/// Every name some layer gives the table at `path`.
fn names_at(layers: &[load::Layer], path: &[String]) -> Vec<String> {
    let steps: Vec<&str> = path.iter().map(String::as_str).collect();
    let mut names = BTreeSet::new();
    for layer in layers {
        if let Some(table) = layer.tree.at(&steps).and_then(|n| n.table()) {
            names.extend(table.entries.keys().cloned());
        }
    }
    names.into_iter().collect()
}

/// Every key of `root`, each table of names opened at the names `names` gives for it.
pub(in crate::config) fn leaves_of(
    root: &Json,
    names: &dyn Fn(&[String]) -> Vec<String>,
) -> Vec<Leaf> {
    let defs = root.get("$defs").and_then(Json::as_object);
    let mut out = Vec::new();
    walk(root, defs, &mut Vec::new(), names, &mut out);
    out
}

fn walk(
    here: &Json,
    defs: Defs<'_>,
    path: &mut Vec<String>,
    names: &dyn Fn(&[String]) -> Vec<String>,
    out: &mut Vec<Leaf>,
) {
    let node = resolve(here, defs);
    if let Some(props) = table(node, defs).and_then(|t| t.get("properties")) {
        for (key, prop) in props.as_object().into_iter().flatten() {
            path.push(key.clone());
            walk(prop, defs, path, names, out);
            path.pop();
        }
        return;
    }
    if let Some(each) = node.get("additionalProperties").filter(|a| a.is_object()) {
        for name in names(path) {
            path.push(name);
            walk(each, defs, path, names, out);
            path.pop();
        }
        return;
    }
    if !path.is_empty() {
        out.push(leaf(here, node, defs, path));
    }
}

/// The table `node` stands for: itself, or the one table among the alternatives of an optional
/// table.
fn table<'a>(node: &'a Json, defs: Defs<'a>) -> Option<&'a Json> {
    if node.get("properties").is_some() {
        return Some(node);
    }
    let alts = ["anyOf", "oneOf"]
        .iter()
        .find_map(|k| node.get(*k).and_then(Json::as_array))?;
    let mut tables = alts
        .iter()
        .map(|a| resolve(a, defs))
        .filter(|a| a.get("properties").is_some());
    let one = tables.next()?;
    tables.next().is_none().then_some(one)
}

fn leaf(here: &Json, node: &Json, defs: Defs<'_>, path: &[String]) -> Leaf {
    let text = |v: &Json| v.get("description").and_then(Json::as_str).map(unwrap);
    let alts = kind::alternatives(node, defs);
    Leaf {
        path: path.to_vec(),
        about: text(here).or_else(|| text(node)).unwrap_or_default(),
        kind: kind::kind(&alts, defs),
        alts,
        default: here
            .get("default")
            .map(kind::toml_text)
            .filter(|t| !t.is_empty()),
    }
}

/// The leaf the schema of `layer` names at `path`, any name standing for any name.
pub(super) fn leaf_at(layer: Layer, path: &[&str]) -> Option<Leaf> {
    let root = match layer {
        Layer::Global => schema::global(),
        Layer::Project | Layer::Local => schema::merged(),
    };
    let defs = root.get("$defs").and_then(Json::as_object);
    let mut here = &root;
    for step in path {
        let node = table(resolve(here, defs), defs).unwrap_or(resolve(here, defs));
        here = match node.get("properties").and_then(|p| p.get(*step)) {
            Some(prop) => prop,
            None => node.get("additionalProperties").filter(|a| a.is_object())?,
        };
    }
    let node = resolve(here, defs);
    let names = node.get("additionalProperties").filter(|a| a.is_object());
    let opens = table(node, defs).is_some() || names.is_some();
    let owned: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
    (!opens).then(|| leaf(here, node, defs, &owned))
}
