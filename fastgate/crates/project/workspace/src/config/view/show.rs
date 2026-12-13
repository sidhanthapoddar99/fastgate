//! `config show`: every value in force, with its source and the values it overrides.

use crate::config::keys::global::SHARED_SECTIONS;
use crate::config::load::{LayerKind, Loaded, LoadedGlobal};
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_index, join_key};
use serde::Serialize;
use serde_json::Value as Json;

/// One leaf of the config.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    /// The dotted key, such as `defaults.tier` or `rule[2].paths`.
    pub key: String,
    pub value: Json,
    pub source: Source,
    /// When the value is not set but taken from another key, that key, such as `defaults.tier`
    /// for a target's tier.
    pub from_key: Option<String>,
    /// Lower layers that set this key too, highest first. Each lost to `source`.
    pub overrides: Vec<Shadow>,
    /// The key is an `env` entry whose name marks a secret, decided from the key's own steps,
    /// because a quoted name can hold a `.` that the dotted key cannot tell apart.
    #[serde(skip)]
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shadow {
    pub value: Json,
    pub source: Source,
}

/// Every value some layer set, with its source and what it overrides.
pub fn set_values(loaded: &Loaded) -> Vec<Row> {
    let mut rows = Vec::new();
    leaves(&loaded.tree, &mut Vec::new(), &mut |path, node| {
        rows.push(Row {
            key: dotted(path),
            value: to_json(node),
            source: node.source.clone(),
            from_key: None,
            overrides: shadows(loaded, path, &node.source),
            secret: secret_path(path),
        });
    });
    mask(&mut rows);
    rows
}

/// Hides every secret value in the rows: an `env` entry whose name marks a secret, and any URL's
/// password, in the value in force and in the values it overrides. The key and its source stay.
fn mask(rows: &mut [Row]) {
    for row in rows {
        let secret_key = row.secret;
        let values =
            std::iter::once(&mut row.value).chain(row.overrides.iter_mut().map(|s| &mut s.value));
        for v in values {
            if let Json::String(text) = v {
                if secret_key {
                    *text = crate::config::secret::MASK.to_owned();
                } else {
                    let mut passwords: Vec<_> =
                        crate::config::secret::url_passwords(text).collect();
                    if !passwords.is_empty() {
                        passwords
                            .sort_unstable_by_key(|password| std::cmp::Reverse(password.len()));
                        *text = crate::config::secret::mask_values(text, &passwords);
                    }
                }
            }
        }
    }
}

/// Every key in force, set or not: a key no layer set shows its built-in default, and a
/// target's tier shows the `general.tier` it takes.
pub fn effective(loaded: &Loaded) -> Vec<Row> {
    let typed = serde_json::to_value(&loaded.project).unwrap_or(Json::Null);
    let mut rows = Vec::new();
    json_leaves(&typed, &mut Vec::new(), &mut |path, value| {
        let set = node_at(&loaded.tree, path);
        rows.push(Row {
            key: dotted(path),
            value: value.clone(),
            source: set.map_or(Source::Default, |n| n.source.clone()),
            from_key: None,
            overrides: set.map_or_else(Vec::new, |n| shadows(loaded, path, &n.source)),
            secret: secret_path(path),
        });
    });
    if loaded.project.rust.test.profile.debug.is_none() {
        rows.push(Row {
            key: "rust.test.profile.debug".into(),
            value: Json::from(0),
            source: Source::Default,
            from_key: None,
            overrides: Vec::new(),
            secret: false,
        });
    }
    let tier = &loaded.project.general.tier;
    for (name, target) in &loaded.project.target {
        if target.value.tier.is_none() {
            rows.push(Row {
                key: join_key(&join_key("target", name), "tier"),
                value: serde_json::to_value(tier.value).unwrap_or(Json::Null),
                source: tier.source.clone(),
                from_key: Some("general.tier".into()),
                overrides: Vec::new(),
                secret: false,
            });
        }
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    mask(&mut rows);
    rows
}

/// The sections that hold for the whole machine, which no project can set: every key with a value,
/// set or not. The sections that projects share are in [`effective`] already.
pub fn global(loaded: &LoadedGlobal) -> Result<Vec<Row>, String> {
    let mut typed = serde_json::to_value(&loaded.global).map_err(|e| e.to_string())?;
    if let Json::Object(sections) = &mut typed {
        sections.retain(|name, _| !SHARED_SECTIONS.contains(&name.as_str()));
    }
    let mut rows = Vec::new();
    json_leaves(&typed, &mut Vec::new(), &mut |path, value| {
        let set = node_at(&loaded.tree, path);
        rows.push(Row {
            key: dotted(path),
            value: value.clone(),
            source: set.map_or(Source::Default, |n| n.source.clone()),
            from_key: None,
            overrides: Vec::new(),
            secret: secret_path(path),
        });
    });
    mask(&mut rows);
    Ok(rows)
}

/// The same key in lower layers. Rules are entries, not settings: one layer's rule `[2]` is not
/// another's, so they have no shadows.
fn shadows(loaded: &Loaded, path: &[Step], winner: &Source) -> Vec<Shadow> {
    let Some(Step::Key(section)) = path.first() else {
        return Vec::new();
    };
    if section == "rule" {
        return Vec::new();
    }
    let shared = SHARED_SECTIONS.contains(&section.as_str());
    loaded
        .layers
        .iter()
        .rev()
        .filter(|l| !matches!(l.kind, LayerKind::Global | LayerKind::Reserve) || shared)
        .filter_map(|l| node_at(&l.tree, path))
        .filter(|n| &n.source != winner)
        .map(|n| Shadow {
            value: to_json(n),
            source: n.source.clone(),
        })
        .collect()
}

/// Calls `f` on each leaf: a value that is not a table or a non-empty list. Each element of a
/// list is its own leaf, because layers and includes can write the elements in different files.
fn leaves(node: &Node, path: &mut Vec<Step>, f: &mut impl FnMut(&[Step], &Node)) {
    match &node.value {
        Value::Table(t) => {
            for (k, e) in &t.entries {
                path.push(Step::Key(k.clone()));
                leaves(&e.node, path, f);
                path.pop();
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (i, item) in items.iter().enumerate() {
                path.push(Step::Index(i));
                leaves(item, path, f);
                path.pop();
            }
        }
        _ => f(path, node),
    }
}

fn json_leaves(v: &Json, path: &mut Vec<Step>, f: &mut impl FnMut(&[Step], &Json)) {
    match v {
        Json::Object(map) => {
            for (k, val) in map {
                path.push(Step::Key(k.clone()));
                json_leaves(val, path, f);
                path.pop();
            }
        }
        Json::Array(items) if !items.is_empty() => {
            for (i, item) in items.iter().enumerate() {
                path.push(Step::Index(i));
                json_leaves(item, path, f);
                path.pop();
            }
        }
        Json::Null => {}
        _ => f(path, v),
    }
}

/// One step down a tree: a table key or an array index.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
}

/// Whether `path` is an `env` entry whose name marks a secret.
fn secret_path(path: &[Step]) -> bool {
    matches!(path, [.., Step::Key(env), Step::Key(name)]
        if env == "env" && fastgate_base::secret::is_secret_name(name))
}

/// The node at a path in a tree.
fn node_at<'a>(tree: &'a Node, path: &[Step]) -> Option<&'a Node> {
    let parts: Vec<String> = path
        .iter()
        .map(|s| match s {
            Step::Key(k) => k.clone(),
            Step::Index(i) => i.to_string(),
        })
        .collect();
    tree.at(&parts.iter().map(String::as_str).collect::<Vec<_>>())
}

/// `rule`, `2`, `paths` as `rule[2].paths`.
fn dotted(path: &[Step]) -> String {
    path.iter().fold(String::new(), |acc, step| match step {
        Step::Key(k) => join_key(&acc, k),
        Step::Index(i) => join_index(&acc, *i),
    })
}

fn to_json(node: &Node) -> Json {
    match &node.value {
        Value::String(s) | Value::Datetime(s) => Json::from(s.as_str()),
        Value::Integer(i) => Json::from(*i),
        Value::Float(x) => Json::from(*x),
        Value::Bool(b) => Json::from(*b),
        Value::Array(items) => Json::Array(items.iter().map(to_json).collect()),
        Value::Table(t) => Json::Object(
            t.entries
                .iter()
                .map(|(k, e)| (k.clone(), to_json(&e.node)))
                .collect(),
        ),
    }
}
