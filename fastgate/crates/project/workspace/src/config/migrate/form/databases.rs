//! The words of fastgate 0.8 for test databases: `[database.<name>]`, a target's `database` and
//! `worker-urls-env`, and `[db]` of the home. Only the migration knows them. So they leave each
//! layer before the loader checks it, and come back into the tree that the converters read.

use crate::config::de::{Sink, Sourced, read};
use crate::config::load::Layer;
use crate::config::tree::merge::{Policy, merge};
use crate::config::tree::{Node, join_key, toml_doc};
use fastgate_diag::Diagnostic;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// The tables, and a target's word for one of them.
const TABLES: &str = "database";
/// The words that a target takes from its own table or from its boundary's.
const OF_A_TARGET: [&str; 2] = [TABLES, "worker-urls-env"];

/// One test database: the server's image, how its template is built, and what each test gets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct DatabaseDef {
    pub image: Sourced<String>,
    /// Server settings, `name=value`.
    #[serde(default)]
    pub settings: Vec<String>,
    /// Arguments for `initdb`.
    #[serde(default)]
    pub initdb_args: Vec<String>,
    /// The schemas of the template.
    pub schemas: Sourced<Vec<String>>,
    /// Globs of the files that the template is built from.
    #[serde(default)]
    pub inputs: Sourced<Vec<String>>,
    /// The command that fills one schema.
    pub build_template: Sourced<Vec<String>>,
    #[serde(default)]
    pub build_env: BTreeMap<String, String>,
    /// Servers to spread the copies over.
    #[serde(default = "one")]
    pub shards: Sourced<u16>,
    connections_per_case: Option<Sourced<u32>>,
    /// The variables of each test.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub before_rename: Option<HookDef>,
    pub after_copy: Option<HookDef>,
    pub before_drop: Option<HookDef>,
    #[serde(rename = "description")]
    _description: Option<String>,
}

fn one() -> Sourced<u16> {
    Sourced::default_value(1)
}

impl DatabaseDef {
    /// The most connections of one test: its own number, or the one that held without it.
    pub(crate) fn connections_per_case(&self) -> u32 {
        const DEFAULT: u32 = 16;
        self.connections_per_case
            .as_ref()
            .map_or(DEFAULT, |most| most.value)
    }
}

/// How often a hook filled in its arguments: once for the copy, or once for each schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum HookExpansion {
    Copy,
    Schema,
}

/// A command around a copy.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct HookDef {
    /// Without it, the words in braces stood as they were written.
    pub expand: Option<HookExpansion>,
    pub command: Sourced<Vec<String>>,
    /// Globs of the tests that it ran for. None are all.
    #[serde(default)]
    pub cases: Sourced<Vec<String>>,
}

/// Takes these words out of the layers, the lowest first, as one tree.
pub(in crate::config) fn take(layers: &mut [Layer]) -> Node {
    let mut taken = Node::empty_table();
    for layer in layers {
        let words = words(&mut layer.tree);
        merge(&mut taken, words, Policy::Over, &mut Vec::new());
    }
    taken
}

fn words(tree: &mut Node) -> Node {
    let mut taken = Node::empty_table();
    move_entry(tree, &mut taken, &[TABLES]);
    for section in ["boundary", "target"] {
        for name in names(tree, section) {
            for word in OF_A_TARGET {
                move_entry(tree, &mut taken, &[section, &name, word]);
            }
        }
    }
    taken
}

fn move_entry(from: &mut Node, to: &mut Node, path: &[&str]) {
    if let Some(entry) = from.take(path) {
        to.put(path, entry);
    }
}

fn names(tree: &Node, section: &str) -> Vec<String> {
    let table = tree.at(&[section]).and_then(Node::table);
    let names = table.into_iter().flat_map(|table| table.entries.keys());
    names.cloned().collect()
}

/// Puts the `[db]` of the old home file `text` into `tree`, which the loader read without it.
pub(super) fn put_home(tree: &mut Node, text: &str, file: &Path) -> Result<(), Vec<Diagnostic>> {
    let mut whole = toml_doc::parse(text, file)?;
    move_entry(&mut whole, tree, &["db"]);
    Ok(())
}

/// The old databases, and the one that each target named.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Databases {
    pub tables: BTreeMap<String, Sourced<DatabaseDef>>,
    named: BTreeMap<String, Sourced<String>>,
}

impl Databases {
    /// Reads them from the whole tree, in which each target has what its boundary says.
    pub(crate) fn read(tree: &Node) -> Result<Self, Vec<Diagnostic>> {
        let sink = Sink::default();
        let tables = tree
            .at(&[TABLES])
            .and_then(|node| read(node, TABLES, &sink));
        let named = names(tree, "target").into_iter().filter_map(|target| {
            let node = tree.at(&["target", &target, TABLES])?;
            let key = join_key(&join_key("target", &target), TABLES);
            Some((target, read(node, &key, &sink)?))
        });
        let named = named.collect();
        let faults = sink.into_diagnostics();
        match faults.is_empty() {
            true => Ok(Self {
                tables: tables.unwrap_or_default(),
                named,
            }),
            false => Err(faults),
        }
    }

    /// The name of the database that `target` asked for.
    pub(crate) fn of(&self, target: &str) -> Option<&Sourced<String>> {
        self.named.get(target)
    }

    /// The variables that the database of `target` gave its tests.
    pub(crate) fn exports(&self, target: &str) -> impl Iterator<Item = &String> {
        let table = self
            .of(target)
            .and_then(|name| self.tables.get(&name.value));
        table.into_iter().flat_map(|table| table.value.env.keys())
    }
}
