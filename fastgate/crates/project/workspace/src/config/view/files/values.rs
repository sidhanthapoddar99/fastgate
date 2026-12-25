//! The merged files, the parts they were merged from, and the name of each place in them.

use super::masked;
use crate::config::form::files::Shelf;
use crate::config::load::{LayerKind, Loaded, LoadedGlobal};
#[cfg(feature = "schema")]
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_key};
use serde_json::Value as Json;

/// The tables of a boundary whose entries are checks of their own. A key leaves the table out:
/// `api.unit.limit`.
pub(in crate::config::view) const CHECKS: [&str; 2] = ["test", "custom"];
/// The group of tests that a boundary has when it names none.
#[cfg(feature = "schema")]
pub(in crate::config::view) const UNIT: &str = "unit";

/// What the files, the variables and the flags say.
#[derive(Debug, Clone, Default)]
pub struct Values<'a> {
    /// The project's files, merged, in their own words.
    pub(in crate::config::view) project: Option<&'a Node>,
    /// The parts of `project`, the lowest first.
    pub(in crate::config::view) levels: &'a [Node],
    /// This computer's settings, the ones that win first.
    machine: Vec<&'a Node>,
}

impl<'a> From<&'a Loaded> for Values<'a> {
    fn from(loaded: &'a Loaded) -> Self {
        let own = |kind: &LayerKind| matches!(kind, LayerKind::Global | LayerKind::Reserve);
        let machine = loaded.layers.iter().rev().filter(|layer| own(&layer.kind));
        Self {
            project: loaded.written(),
            levels: loaded.levels(),
            machine: machine.map(|layer| &layer.tree).collect(),
        }
    }
}

impl<'a> From<&'a LoadedGlobal> for Values<'a> {
    fn from(global: &'a LoadedGlobal) -> Self {
        Self {
            project: None,
            levels: &[],
            machine: vec![&global.tree, &global.base],
        }
    }
}

impl<'a> Values<'a> {
    /// A project that has only these merged files, on a computer with these settings.
    #[cfg(all(test, feature = "schema"))]
    pub(in crate::config::view) fn of(project: &'a Node, home: Option<&'a Node>) -> Self {
        Self {
            project: Some(project),
            machine: home.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether this computer's own settings are among them.
    #[cfg(feature = "schema")]
    pub(in crate::config::view) const fn has_home(&self) -> bool {
        !self.machine.is_empty()
    }

    /// The value in force at the key `names`.
    #[cfg(feature = "schema")]
    pub(in crate::config::view) fn at(&self, names: &[&str]) -> Option<&'a Node> {
        self.every(names).next()
    }

    /// The values that `winner`, the one in force at the key `names`, beat there, the highest
    /// first. Tables merge, and so do some lists, so only a leaf beats another.
    pub(in crate::config::view) fn beaten(&self, names: &[&str], winner: &Node) -> Vec<&'a Node> {
        let table = |node: &Node| node.table().is_some();
        if table(winner) {
            return Vec::new();
        }
        let levels = self
            .levels
            .iter()
            .rev()
            .filter(|level| !level.is_empty_table())
            .filter_map(|level| level.at(names));
        let lower = levels.chain(self.every(names).skip(1));
        let lower = lower.filter(|node| node.source != winner.source && !table(node));
        let parts = |node: &&Node| match (&winner.value, &node.value) {
            (Value::Array(all), Value::Array(part)) => part
                .iter()
                .any(|one| all.iter().any(|held| held.source == one.source)),
            _ => false,
        };
        lower.filter(|node| !parts(node)).collect()
    }

    fn every<'b>(&'b self, names: &'b [&'b str]) -> impl Iterator<Item = &'a Node> + 'b {
        let in_project = self.project.and_then(|tree| tree.at(names));
        in_project.into_iter().chain(self.own(names))
    }

    /// The value of this computer's own settings at the key `names`.
    fn own<'b>(&'b self, names: &'b [&'b str]) -> impl Iterator<Item = &'a Node> + 'b {
        self.machine
            .iter()
            .filter_map(move |tree| tree.at(names).or_else(|| renamed(tree, names)))
    }

    /// The value that each place sets at the key `names`, the one in force first. A list that is put
    /// together from more places shows the part of each.
    #[cfg(feature = "schema")]
    pub(in crate::config::view) fn set(&self, names: &[&str]) -> Vec<&'a Node> {
        // A `--set` is no level: it stands in the merged files alone.
        let merged = self.project.and_then(|tree| tree.at(names));
        let forced = merged.filter(
            |node| matches!(&node.source, Source::Flag { flag } if flag.starts_with("--set ")),
        );
        let levels = self.levels.iter().rev().filter_map(|level| level.at(names));
        let all = forced.into_iter().chain(levels).chain(self.own(names));
        all.filter(|node| node.table().is_none()).collect()
    }

    /// Calls `f` with each value that something sets: its place, its number when it is an entry of
    /// a list of tables, and the node there. A list of plain values is one value. This computer's
    /// own settings come after the project's.
    pub(in crate::config::view) fn each(&self, f: &mut Each<'_, 'a>) {
        if let Some(tree) = self.project {
            leaves(tree, &mut Vec::new(), f);
        }
        for (at, tree) in self.machine.iter().enumerate() {
            let higher = &self.machine[..at];
            leaves(tree, &mut Vec::new(), &mut |names, entry, node| {
                let own = node.original_key.as_deref();
                let names = own.map_or_else(|| names.to_vec(), |name| vec![name]);
                if !higher.iter().any(|tree| tree.at(&names).is_some()) {
                    f(&names, entry, node);
                }
            });
        }
    }
}

pub(in crate::config::view) type Each<'f, 'a> = dyn FnMut(&[&str], Option<usize>, &'a Node) + 'f;

/// A setting of the computer that stands under another name in the model keeps the one that its
/// file has.
fn renamed<'a>(tree: &'a Node, names: &[&str]) -> Option<&'a Node> {
    let [name] = names else {
        return None;
    };
    let tables = tree.table()?.entries.values();
    let tables = tables.filter_map(|entry| entry.node.table());
    let mut values = tables.flat_map(|table| table.entries.values());
    let of_name = |node: &&Node| node.original_key.as_deref() == Some(name);
    values.find_map(|entry| Some(&entry.node).filter(of_name))
}

/// Calls `f` as [`Values::each`] does, for one tree.
pub(in crate::config::view) fn leaves<'a>(
    node: &'a Node,
    names: &mut Vec<&'a str>,
    f: &mut Each<'_, 'a>,
) {
    match &node.value {
        Value::Table(table) => {
            for (name, entry) in &table.entries {
                names.push(name);
                leaves(&entry.node, names, f);
                names.pop();
            }
        }
        Value::Array(items) if items.iter().any(|item| item.table().is_some()) => {
            for (at, item) in items.iter().enumerate() {
                f(names, Some(at), item);
            }
        }
        _ => f(names, None, node),
    }
}

/// Whether a view hides a part of the value.
#[cfg(feature = "schema")]
pub(in crate::config::view) fn is_masked(node: &Node, names: &[&str]) -> bool {
    shown(node, names) != as_written(node)
}

/// The value as a view shows it, with secrets masked. A number that would lose a digit, such as
/// `1.10`, stays as it was written.
pub(in crate::config::view) fn shown(node: &Node, names: &[&str]) -> Json {
    masked(as_written(node), names)
}

fn as_written(node: &Node) -> Json {
    match (&node.value, &node.written) {
        (Value::Float(_), Some(text)) => Json::from(text.as_str()),
        (Value::Array(items), _) => items.iter().map(as_written).collect(),
        (Value::Table(table), _) => {
            let entries = table.entries.iter();
            entries
                .map(|(name, entry)| (name.clone(), as_written(&entry.node)))
                .collect()
        }
        _ => node.to_json(),
    }
}

/// The key of a place in the merged files as a person writes it: `api.limit` for one of a
/// boundary, `api.unit.limit` for one of its checks, and `languages.rust.build-type` for others.
pub(in crate::config::view) fn dotted(names: &[&str]) -> String {
    let names = match names {
        [shelf, name, rest @ ..] if *shelf == Shelf::Boundaries.name() => {
            let rest = match rest {
                [table, check @ ..] if CHECKS.contains(table) && !check.is_empty() => check,
                rest => rest,
            };
            [&[*name], rest].concat()
        }
        names => names.to_vec(),
    };
    let names = names.into_iter();
    names.fold(String::new(), |key, name| join_key(&key, name))
}
