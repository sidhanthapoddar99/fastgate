//! The model as a tree of values. Each value keeps the place and the key of the file that said it,
//! so every later fault names what its author wrote.

use crate::config::de::Sourced;
use crate::config::form::keys::words::Text;
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Table, Value};
use serde::Serialize;
use serde_json::Value as Json;
use std::collections::BTreeMap;

/// Where something stands, without what stands there.
pub(crate) type Place = Sourced<()>;

/// The place of `at`.
pub(crate) fn place<T>(at: &Sourced<T>) -> Place {
    placed(at, ())
}

/// `value` at the place of `at`.
pub(crate) fn placed<T, U>(at: &Sourced<T>, value: U) -> Sourced<U> {
    Sourced {
        value,
        source: at.source.clone(),
        key: at.key.clone(),
    }
}

/// One value as a node with its place.
pub(crate) fn node<T: Serialize>(at: &Sourced<T>) -> Node {
    let json = serde_json::to_value(&at.value).expect("a config value is plain data");
    spot(at, plain(json, &at.source))
}

/// A list whose items keep a place each. The list has the place of its first item.
pub(crate) fn list(items: &[Text]) -> Option<Node> {
    let first = items.first()?;
    let nodes = items.iter().map(node).collect();
    let mut made = spot(first, Value::Array(nodes));
    let whole = first.key.rsplit_once('[').map(|(whole, _)| whole);
    made.original_key = whole.map(str::to_owned).or(made.original_key);
    Some(made)
}

fn spot<T>(at: &Sourced<T>, value: Value) -> Node {
    let mut node = Node::new(value, at.source.clone());
    node.original_key = Some(at.key.clone()).filter(|key| !key.is_empty());
    node
}

fn plain(json: Json, source: &Source) -> Value {
    match json {
        Json::Bool(value) => Value::Bool(value),
        Json::Number(number) => number.as_i64().map_or_else(
            || Value::Float(number.as_f64().unwrap_or_default()),
            Value::Integer,
        ),
        Json::String(text) => Value::String(text),
        Json::Array(items) => {
            let items = items.into_iter();
            let nodes = items.map(|item| Node::new(plain(item, source), source.clone()));
            Value::Array(nodes.collect())
        }
        Json::Object(fields) => {
            let mut table = Table::default();
            for (key, value) in fields {
                let node = Node::new(plain(value, source), source.clone());
                let key_source = source.clone();
                table.entries.insert(key, Entry { key_source, node });
            }
            Value::Table(table)
        }
        Json::Null => Value::Table(Table::default()),
    }
}

/// One table of the model, such as a target.
#[derive(Debug, Clone)]
pub(crate) struct Out {
    pub(crate) node: Node,
}

impl Out {
    /// An empty table at a place.
    pub(crate) fn at(at: &Place) -> Self {
        Self {
            node: spot(at, Value::Table(Table::default())),
        }
    }

    pub(crate) fn node(&mut self, path: &[&str], node: Node) {
        let entry = Entry {
            key_source: node.source.clone(),
            node,
        };
        self.node.put(path, entry);
    }

    /// A value that the lowering chose, at the place of what led to it.
    pub(crate) fn word(&mut self, path: &[&str], at: &Place, value: impl Into<Json>) {
        self.node(path, node(&placed(at, value.into())));
    }

    pub(crate) fn set<T: Serialize>(&mut self, path: &[&str], value: Option<&Sourced<T>>) {
        if let Some(value) = value {
            self.node(path, node(value));
        }
    }

    /// Omission leaves container use unknown. Only a written empty list promises fakes.
    pub(crate) fn images(&mut self, at: &Place, images: Option<&[Text]>) {
        match images {
            Some([]) => self.word(&["fake-containers"], at, true),
            Some(names) => self.list(&["container-images"], names),
            None => {}
        }
    }

    pub(crate) fn list(&mut self, path: &[&str], items: &[Text]) {
        if let Some(list) = list(items) {
            self.node(path, list);
        }
    }

    pub(crate) fn map(&mut self, path: &[&str], values: &BTreeMap<String, Text>) {
        for (name, value) in values {
            let path: Vec<&str> = path.iter().copied().chain([name.as_str()]).collect();
            self.node(&path, node(value));
        }
    }

    pub(crate) fn lists(&mut self, path: &[&str], values: &BTreeMap<String, Sourced<Vec<Text>>>) {
        for (name, items) in values {
            let nodes = items.value.iter().map(node).collect();
            let list = spot(items, Value::Array(nodes));
            let path: Vec<&str> = path.iter().copied().chain([name.as_str()]).collect();
            self.node(&path, list);
        }
    }

    pub(crate) fn has(&self, path: &[&str]) -> bool {
        self.node.at(path).is_some()
    }
}
