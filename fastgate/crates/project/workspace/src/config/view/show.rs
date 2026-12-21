//! `config show`: every value in force, with its source and the values it overrides.

use crate::config::keys::global::{MACHINE_KEYS, PASS_LIMIT, SHARED_SECTIONS};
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
            value: node.to_json(),
            source: node.source.clone(),
            from_key: None,
            overrides: shadows(loaded, path, &node.source),
            secret: secret_path(path),
        });
    });
    reserve_flags(loaded, &mut rows);
    mask(&mut rows);
    rows
}

fn reserve_flags(loaded: &Loaded, rows: &mut Vec<Row>) {
    for layer in &loaded.layers {
        if layer.kind == LayerKind::Reserve && layer.file.is_none() {
            leaves(&layer.tree, &mut Vec::new(), &mut |path, node| {
                rows.push(Row {
                    key: dotted(path),
                    value: node.to_json(),
                    source: node.source.clone(),
                    from_key: None,
                    overrides: shadows(loaded, path, &node.source),
                    secret: false,
                });
            });
        }
    }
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
                    *text = fastgate_base::secret::MASK.to_owned();
                } else {
                    let mut passwords: Vec<_> =
                        fastgate_base::secret::url_passwords(text).collect();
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

/// The values a view hides as secrets: each `env` or `build-env` entry whose name marks one, in every layer,
/// overridden or not. A text that holds the config files whole, such as an export, masks them.
pub fn secret_values(loaded: &Loaded) -> Vec<String> {
    let mut values = Vec::new();
    for layer in &loaded.layers {
        leaves(&layer.tree, &mut Vec::new(), &mut |path, node| {
            if let (true, Json::String(text)) = (secret_path(path), node.to_json()) {
                values.push(text);
            }
        });
    }
    values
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
            from_key: set.and_then(|n| {
                n.original_key
                    .clone()
                    .filter(|k| k.starts_with("boundary."))
            }),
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
    reserve_flags(loaded, &mut rows);
    mask(&mut rows);
    rows
}

/// The keys that hold for the whole machine, which no project can set: every one with a value, set
/// or not. The keys that projects share are in [`effective`] already.
pub fn global(loaded: &LoadedGlobal) -> Result<Vec<Row>, String> {
    let mut typed = serde_json::to_value(&loaded.global).map_err(|e| e.to_string())?;
    if let Json::Object(sections) = &mut typed {
        sections.retain(|name, section| machine_part(name, section));
        if let Some(Json::Object(retention)) = sections.get_mut(PASS_LIMIT[0]) {
            retention.remove(PASS_LIMIT[1]);
        }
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

/// Takes the keys that projects share out of a section of the global config, and says whether any
/// key is left.
fn machine_part(name: &str, section: &mut Json) -> bool {
    if !SHARED_SECTIONS.contains(&name) {
        return true;
    }
    let Json::Object(keys) = section else {
        return false;
    };
    keys.retain(|key, _| MACHINE_KEYS.contains(&join_key(name, key).as_str()));
    !keys.is_empty()
}

/// The same key in lower layers. Rules, skipped cases and accepted findings are entries, not settings: one layer's rule `[2]` is not
/// another's, so they have no shadows.
fn shadows(loaded: &Loaded, path: &[Step], winner: &Source) -> Vec<Shadow> {
    let Some(Step::Key(section)) = path.first() else {
        return Vec::new();
    };
    let accepted = section == "vulnerabilities"
        && matches!(path.get(1), Some(Step::Key(key)) if key == "accept");
    if section == "rule" || section == "skip" || accepted {
        return Vec::new();
    }
    let shared = section == "reserve"
        || SHARED_SECTIONS.contains(&section.as_str())
        || section == PASS_LIMIT[0];
    loaded
        .layers
        .iter()
        .rev()
        .filter(|l| !matches!(l.kind, LayerKind::Global | LayerKind::Reserve) || shared)
        .filter_map(|l| node_at(&l.tree, path))
        .filter(|n| &n.source != winner)
        .map(|n| Shadow {
            value: n.to_json(),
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
/// A variable whose name marks a secret, in any table of variables: a test's `env` or a
/// database's `build-env`.
fn secret_path(path: &[Step]) -> bool {
    matches!(path, [.., Step::Key(env), Step::Key(name)]
        if matches!(env.as_str(), "env" | "build-env" | "build_env")
            && fastgate_base::secret::is_secret_name(name))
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
