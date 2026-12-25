//! Reads typed structs out of a [`Node`] tree with serde, so every error carries the source and the
//! dotted key of the value that caused it.
//!
//! Two things go beyond a plain serde deserializer:
//! - An unknown key in a struct is recorded in the [`Sink`] and skipped, so one pass reports every
//!   unknown key instead of stopping at the first.
//! - [`Sourced`] receives the source and key of its value, which is how the model's patterns,
//!   rules and targets know where they were written.

mod error;
mod node;
mod shape;
mod sourced;

pub(in crate::config) use error::closest;
pub use error::{DeError, Kind};
pub(in crate::config) use sourced::DATE;
pub use sourced::Sourced;

use crate::config::tree::Node;
use crate::config::tree::source::Source;
use fastgate_diag::Diagnostic;
use node::NodeDe;
use serde::de::DeserializeOwned;
use std::cell::RefCell;

/// Errors recorded while reading, in the order they were found.
#[derive(Debug, Default)]
pub struct Sink {
    errors: RefCell<Vec<DeError>>,
    /// Whether each value keeps the key that its file has, not the one of the tree it stands in.
    written: bool,
}

impl Sink {
    /// For a tree that was made from files with keys of their own.
    pub(in crate::config) fn of_files() -> Self {
        Self {
            written: true,
            ..Self::default()
        }
    }

    pub fn push(&self, e: DeError) {
        self.errors.borrow_mut().push(e);
    }

    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.errors
            .into_inner()
            .iter()
            .map(DeError::to_diagnostic)
            .collect()
    }

    /// The errors themselves, for a reader with words of its own for some of them.
    pub(in crate::config) fn into_errors(self) -> Vec<DeError> {
        self.errors.into_inner()
    }

    pub fn is_empty(&self) -> bool {
        self.errors.borrow().is_empty()
    }
}

/// Reads a `T` from a node. On failure the error goes into the sink and the result is `None`.
pub fn read<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) -> Option<T> {
    let de = NodeDe::new(node, key.to_owned(), sink);
    match T::deserialize(de) {
        Ok(v) => Some(v),
        Err(e) => {
            sink.push(e.locate(&node.source, key));
            None
        }
    }
}

/// Checks one key at a time of a table as a `T`, keeping every fault but a missing key. A layer
/// is a fragment, so a key it leaves out may come from another layer; and reading each key on
/// its own means one bad value never hides the next.
pub fn check_fields<T: DeserializeOwned>(node: &Node, key: &str, sink: &Sink) {
    let Some(table) = node.table() else {
        let _ = read::<T>(node, key, sink);
        return;
    };
    for (name, entry) in &table.entries {
        let mut one = crate::config::tree::Table::default();
        one.entries.insert(name.clone(), entry.clone());
        let part = Node {
            value: crate::config::tree::Value::Table(one),
            ..node.clone_shallow()
        };
        let scratch = Sink::default();
        let _ = read::<T>(&part, key, &scratch);
        for e in scratch.errors.into_inner() {
            if e.kind != Kind::MissingKey {
                sink.push(e);
            }
        }
    }
}

/// Records an unknown key at the place the key was written.
pub fn unknown_key(sink: &Sink, key_source: &Source, key: String, allowed: &[&str]) {
    let mut e = DeError::new(
        Kind::UnknownKey {
            allowed: allowed.iter().map(|s| (*s).to_owned()).collect(),
        },
        format!("unknown key `{key}`"),
    );
    e.source = Some(key_source.clone());
    e.key = key;
    sink.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::toml_doc;
    use serde::Deserialize;
    use std::path::Path;

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct Thing {
        name: Sourced<String>,
        #[serde(default)]
        list: Vec<Sourced<String>>,
        #[allow(dead_code)]
        count: Option<u32>,
    }

    fn doc(text: &str) -> Node {
        toml_doc::parse(text, Path::new("t.toml")).expect("parses")
    }

    #[test]
    fn sourced_values_know_their_place_and_key() {
        let node = doc("[t]\nname = \"a\"\nlist = [\"x\", \"y\"]\n");
        let sink = Sink::default();
        let t: Thing = read(node.at(&["t"]).expect("t"), "t", &sink).expect("reads");
        assert!(sink.is_empty());
        assert_eq!(t.name.value, "a");
        assert_eq!(t.name.key, "t.name");
        assert_eq!(t.name.source.to_string(), "t.toml:2:8");
        assert_eq!(t.list[1].key, "t.list[1]");
        assert_eq!(t.list[1].source.to_string(), "t.toml:3:14");
    }

    #[test]
    fn every_unknown_key_is_reported_and_the_rest_still_reads() {
        let node = doc("name = \"a\"\nnaem = 1\nlits = []\n");
        let sink = Sink::default();
        let t: Option<Thing> = read(&node, "", &sink);
        assert!(t.is_some());
        let diags = sink.into_diagnostics();
        assert_eq!(diags.len(), 2);
        assert!(diags.iter().all(|d| d.code.id == "FG2010"));
        assert_eq!(diags[0].cause, "unknown key `lits`");
        assert!(diags[0].notes.iter().any(|n| n == "did you mean `list`?"));
        let loc = diags[1].location.as_ref().expect("located");
        assert_eq!((loc.line, loc.key.as_deref()), (Some(2), Some("naem")));
    }

    #[test]
    fn a_wrong_type_points_at_the_value() {
        let node = doc("name = \"a\"\nlist = [\"x\", 3]\n");
        let sink = Sink::default();
        assert!(read::<Thing>(&node, "", &sink).is_none());
        let d = &sink.into_diagnostics()[0];
        assert_eq!(d.code.id, "FG2011");
        assert_eq!(d.cause, "`list[1]`: expected a string, found integer `3`");
        assert_eq!(d.location.as_ref().and_then(|l| l.column), Some(14));
    }

    #[test]
    fn a_missing_key_points_at_its_table() {
        let node = doc("[t]\nlist = []\n");
        let sink = Sink::default();
        assert!(read::<Thing>(node.at(&["t"]).expect("t"), "t", &sink).is_none());
        let d = &sink.into_diagnostics()[0];
        assert_eq!(d.code.id, "FG2012");
        assert_eq!(d.cause, "`t.name` is required");
        // A table's place is its header.
        assert_eq!(d.location.as_ref().and_then(|l| l.line), Some(1));
    }
}
