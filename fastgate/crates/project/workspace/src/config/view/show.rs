//! `config show`: every value in force, in the words of the files, with its source and the values
//! it beat.

use crate::config::load::Loaded;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_index};
use crate::config::view::files::{Values, dotted, is_secret, shown};
use serde::Serialize;
use serde_json::Value as Json;

/// One value of the config. A list of plain values is one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    /// The dotted key, such as `checks.limit` or `api.unit.reads`.
    pub key: String,
    pub value: Json,
    pub source: Source,
    /// When the value is not set but taken from another key, that key, such as `checks.limit` for
    /// the `api.unit.limit` of a group of tests.
    pub from_key: Option<String>,
    /// Lower places that set this key too, highest first. Each lost to `source`.
    pub overrides: Vec<Shadow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shadow {
    pub value: Json,
    pub source: Source,
}

/// Every value that a file, a variable or a flag sets, with its place and the values it beat.
pub fn set_values(loaded: &Loaded) -> Vec<Row> {
    let values = Values::from(loaded);
    let mut rows = Vec::new();
    values.each(&mut |names, entry, node| {
        // The entries of a list of tables all count, whichever file they stand in.
        let beaten = match entry {
            Some(_) => Vec::new(),
            None => values.beaten(names, node),
        };
        let beaten = beaten.into_iter();
        let key = dotted(names);
        rows.push(Row {
            key: entry.map_or_else(|| key.clone(), |at| join_index(&key, at)),
            value: shown(node, names),
            source: node.source.clone(),
            from_key: None,
            overrides: beaten
                .map(|node| Shadow {
                    value: shown(node, names),
                    source: node.source.clone(),
                })
                .collect(),
        });
    });
    rows
}

/// The same, with the normal value of each key that nothing sets and the value that a key takes
/// from a wider place. A key whose normal value is nothing is left out. The schemas say which those
/// are, so a build without the `schema` feature has only the values that something sets.
#[cfg(feature = "schema")]
pub fn effective(loaded: &Loaded) -> Vec<Row> {
    use crate::config::view::files::{held::held, unset::unset};
    let values = Values::from(loaded);
    let mut rows = set_values(loaded);
    for (at, shape) in unset(&values) {
        let (Some(held), _) = held(&values, &at, &shape) else {
            continue;
        };
        let nothing = match &held.value {
            Json::Array(items) => items.is_empty(),
            Json::Object(keys) => keys.is_empty(),
            _ => false,
        };
        if !nothing {
            rows.push(Row {
                key: at.dotted(),
                value: held.value,
                source: held.source,
                from_key: held.from_key,
                overrides: Vec::new(),
            });
        }
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    rows
}

/// Every value that something sets, because this build knows no normal values.
#[cfg(not(feature = "schema"))]
pub fn effective(loaded: &Loaded) -> Vec<Row> {
    set_values(loaded)
}

/// The values a view hides as secrets: each `env` entry whose name marks one, in every layer and
/// every file, overridden or not. A text that holds the config files whole, such as an export, masks
/// them.
pub fn secret_values(loaded: &Loaded) -> Vec<String> {
    let mut values = Vec::new();
    let layers = loaded.layers.iter().map(|layer| &layer.tree);
    for tree in layers.chain(loaded.levels()).chain([loaded.written()]) {
        secrets(tree, "", &mut values);
    }
    values
}

/// Adds each secret below `node`, which stands in the table `parent`.
fn secrets(node: &Node, parent: &str, values: &mut Vec<String>) {
    match &node.value {
        Value::Table(table) => {
            for (name, entry) in &table.entries {
                if is_secret(parent, name)
                    && let Json::String(text) = entry.node.to_json()
                {
                    values.push(text);
                }
                secrets(&entry.node, name, values);
            }
        }
        Value::Array(items) => {
            for item in items {
                secrets(item, "", values);
            }
        }
        _ => {}
    }
}
