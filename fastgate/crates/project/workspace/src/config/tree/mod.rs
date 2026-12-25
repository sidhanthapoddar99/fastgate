//! A config document as a tree of values, each with its source. Every layer (a TOML or YAML file, the extra
//! JSON, the environment, the flags) becomes one tree, the layers merge into one, and only then are
//! the typed structs read from it, so every leaf of the result still knows where it came from.

use source::Source;
use std::collections::BTreeMap;

pub mod json_doc;
mod json_strict;
pub mod merge;
pub mod source;
pub mod toml_doc;
pub(in crate::config) mod yaml_doc;

/// One value and where it was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub value: Value,
    pub source: Source,
    /// For an element of an array, its index in the file that wrote it. Merging joins `rule`
    /// lists, so an error about a rule names its place in its own file, not in the joined list.
    pub local_index: Option<usize>,
    /// When a renamed key or alias was normalized to its new path, the original table and key
    /// spelling (such as `defaults.budget` or `testing.threads`) for diagnostics and `explain`.
    pub original_key: Option<String>,
    /// A bare number or true/false as it stands in a YAML file, such as `1.10`. Where the config
    /// wants a text, this is the text.
    pub written: Option<String>,
}

impl Node {
    /// This node's place, without its value.
    pub fn clone_shallow(&self) -> Self {
        Self {
            value: Value::Bool(false),
            source: self.source.clone(),
            local_index: self.local_index,
            original_key: self.original_key.clone(),
            written: None,
        }
    }

    /// An empty table that no layer wrote.
    pub fn empty_table() -> Self {
        Self::new(Value::Table(Table::default()), Source::Default)
    }

    /// A node that is no array element.
    pub fn new(value: Value, source: Source) -> Self {
        Self {
            value,
            source,
            local_index: None,
            original_key: None,
            written: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Integer(i64),
    Float(f64),
    Bool(bool),
    /// A TOML date or time, kept as its text. No key takes one, so it only ever fails a type check.
    Datetime(String),
    Array(Vec<Node>),
    Table(Table),
}

impl Value {
    /// The name a type error uses for this value.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::String(_) => "a string",
            Self::Integer(_) => "an integer",
            Self::Float(_) => "a float",
            Self::Bool(_) => "a boolean",
            Self::Datetime(_) => "a date",
            Self::Array(_) => "an array",
            Self::Table(_) => "a table",
        }
    }
}

/// A table: keys in sorted order, each with the place the key itself was written.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Where the key was written, which is where an unknown key is reported.
    pub key_source: Source,
    pub node: Node,
}

impl Table {
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries.get(key).map(|e| &e.node)
    }
}

impl Node {
    pub fn table(&self) -> Option<&Table> {
        match &self.value {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    pub fn table_mut(&mut self) -> Option<&mut Table> {
        match &mut self.value {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    /// The node at a key path, such as `["boundary", "api", "paths"]`. An array step is its index.
    pub fn at(&self, path: &[&str]) -> Option<&Node> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        let next = match &self.value {
            Value::Table(t) => t.get(first)?,
            Value::Array(items) => items.get(first.parse::<usize>().ok()?)?,
            _ => return None,
        };
        next.at(rest)
    }

    /// The entry at a key path, with the place of its key.
    pub fn entry(&self, path: &[&str]) -> Option<&Entry> {
        let (last, parents) = path.split_last()?;
        self.at(parents)?.table()?.entries.get(*last)
    }

    /// Takes the entry at a key path out of its table.
    pub fn take(&mut self, path: &[&str]) -> Option<Entry> {
        let (last, parents) = path.split_last()?;
        let mut node = self;
        for part in parents {
            node = &mut node.table_mut()?.entries.get_mut(*part)?.node;
        }
        node.table_mut()?.entries.remove(*last)
    }

    /// Puts an entry at a key path, over what is there. A table it makes on the way takes the
    /// place of the entry's key. Nothing changes when the way leads through a value.
    pub fn put(&mut self, path: &[&str], entry: Entry) {
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let mut node = self;
        for part in parents {
            let Some(table) = node.table_mut() else {
                return;
            };
            let next = table
                .entries
                .entry((*part).to_owned())
                .or_insert_with(|| Entry {
                    key_source: entry.key_source.clone(),
                    node: Self::new(Value::Table(Table::default()), entry.key_source.clone()),
                });
            node = &mut next.node;
        }
        if let Some(table) = node.table_mut() {
            table.entries.insert((*last).to_owned(), entry);
        }
    }

    pub fn is_empty_table(&self) -> bool {
        self.table().is_some_and(|table| table.entries.is_empty())
    }

    /// The value without its places.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as Json;
        match &self.value {
            Value::String(s) | Value::Datetime(s) => Json::from(s.as_str()),
            Value::Integer(i) => Json::from(*i),
            Value::Float(x) => Json::from(*x),
            Value::Bool(b) => Json::from(*b),
            Value::Array(items) => items.iter().map(Self::to_json).collect(),
            Value::Table(t) => t
                .entries
                .iter()
                .map(|(k, e)| (k.clone(), e.node.to_json()))
                .collect(),
        }
    }
}

/// The dotted form of a key path, quoting a segment that is not a bare TOML key.
pub fn join_key(parent: &str, key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let key = if bare {
        key.to_owned()
    } else {
        format!("{key:?}")
    };
    if parent.is_empty() {
        key
    } else {
        format!("{parent}.{key}")
    }
}

/// The key path of an array element, such as `rule[3]`.
pub fn join_index(parent: &str, index: usize) -> String {
    format!("{parent}[{index}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_join_with_dots_and_quote_when_needed() {
        assert_eq!(join_key("", "target"), "target");
        assert_eq!(join_key("target", "platform-api"), "target.platform-api");
        assert_eq!(join_key("target", "a.b"), "target.\"a.b\"");
        assert_eq!(join_index("rule", 2), "rule[2]");
    }
}
