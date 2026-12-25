//! The merged files as typed values. Every fault of every file comes back in one pass: each key is
//! read alone, so one bad value never hides the next.

use super::files::Shelf;
use super::hints;
use super::keys::boundary::{Boundary, Custom, Group};
use super::keys::language::Languages;
use super::keys::project::Project;
use super::keys::recipe::{Block, Recipe};
use super::keys::resource::{Resource, Service};
use super::keys::skip::Skip;
use super::tree::SKIP;
use crate::config::build::duration;
use crate::config::de::{DeError, Sink, Sourced, check_fields, read};
use crate::config::tree::{Node, Table, Value, join_index, join_key};
use fastgate_diag::Diagnostic;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

/// Every file of a project, merged and read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Form {
    pub(crate) project: Sourced<Project>,
    pub(crate) languages: Languages,
    pub(crate) recipes: BTreeMap<String, Sourced<Recipe>>,
    pub(crate) resources: BTreeMap<String, Sourced<Resource>>,
    pub(crate) boundaries: BTreeMap<String, Sourced<Boundary>>,
    pub(crate) skip: Vec<Sourced<Skip>>,
}

/// Every fault of one level alone. A key that a level leaves out can stand in another one.
pub(crate) fn faults(tree: &Node) -> Vec<Diagnostic> {
    let mut all = Faults::default();
    all.fields::<Project>(&project_part(tree), "");
    if let Some(checks) = tree.at(&["checks"]) {
        all.0.extend(bad_limits(checks, "checks"));
    }
    all.parts::<Boundary>(tree, Shelf::Boundaries, "", &["test", "custom"]);
    for (name, node) in named(tree, Shelf::Boundaries) {
        all.each::<Group>(node, name, "test");
        all.each::<Custom>(node, name, "custom");
    }
    all.parts::<Recipe>(tree, Shelf::Recipes, "recipes", &["blocks"]);
    for (name, node) in named(tree, Shelf::Recipes) {
        all.each::<Block>(node, &join_key("recipes", name), "blocks");
    }
    all.parts::<Resource>(tree, Shelf::Resources, "resources", &["services"]);
    for (name, node) in named(tree, Shelf::Resources) {
        all.each::<Service>(node, &join_key("resources", name), "services");
    }
    language_faults(tree, &mut all);
    if let Some(list) = tree.at(&[SKIP])
        && let Value::Array(items) = &list.value
    {
        for (index, item) in items.iter().enumerate() {
            all.fields::<Skip>(item, &join_index(SKIP, index));
        }
    }
    all.0
}

fn language_faults(tree: &Node, all: &mut Faults) {
    use super::keys::language as of;
    use super::keys::words::Language;
    for (name, node) in named(tree, Shelf::Languages) {
        let key = join_key(Shelf::Languages.name(), name);
        match Language::of_word(name) {
            Some(Language::Rust) => all.fields::<of::Rust>(node, &key),
            Some(Language::Python) => all.fields::<of::Python>(node, &key),
            Some(Language::TypeScript) => all.fields::<of::TypeScript>(node, &key),
            Some(Language::JavaScript) => all.fields::<of::JavaScript>(node, &key),
            Some(Language::Go) => all.fields::<of::Go>(node, &key),
            Some(Language::C) => all.fields::<of::C>(node, &key),
            Some(Language::CSharp) => all.fields::<of::CSharp>(node, &key),
            None => {}
        }
    }
}

/// The merged levels, typed. A fault here is one that only the whole shows, such as a key that is
/// missing everywhere.
pub(crate) fn whole(tree: &Node) -> Result<Form, Vec<Diagnostic>> {
    let sink = Sink::default();
    let part = project_part(tree);
    let form = Form {
        project: read(&part, "", &sink).unwrap_or_default(),
        languages: tree
            .at(&[Shelf::Languages.name()])
            .and_then(|node| read(node, Shelf::Languages.name(), &sink))
            .unwrap_or_default(),
        recipes: each(tree, Shelf::Recipes, "recipes", &sink),
        resources: each(tree, Shelf::Resources, "resources", &sink),
        boundaries: each(tree, Shelf::Boundaries, "", &sink),
        skip: tree
            .at(&[SKIP])
            .and_then(|node| read(node, SKIP, &sink))
            .unwrap_or_default(),
    };
    let faults: Vec<_> = sink.into_errors().iter().map(hints::diagnostic).collect();
    if faults.is_empty() {
        Ok(form)
    } else {
        Err(faults)
    }
}

fn each<T: DeserializeOwned>(
    tree: &Node,
    shelf: Shelf,
    under: &str,
    sink: &Sink,
) -> BTreeMap<String, T> {
    named(tree, shelf)
        .filter_map(|(name, node)| Some((name.clone(), read(node, &join_key(under, name), sink)?)))
        .collect()
}

/// The files of one folder, by name.
pub(crate) fn named(tree: &Node, shelf: Shelf) -> impl Iterator<Item = (&String, &Node)> {
    let table = tree.at(&[shelf.name()]).and_then(Node::table);
    let entries = table.into_iter().flat_map(|table| &table.entries);
    entries.map(|(name, entry)| (name, &entry.node))
}

/// The tree without what stands in files of its own.
fn project_part(tree: &Node) -> Node {
    let own = |key: &str| key != SKIP && Shelf::ALL.iter().all(|shelf| shelf.name() != key);
    only(tree, own)
}

/// `node`, a table, with the keys that `keep` names.
fn only(node: &Node, keep: impl Fn(&str) -> bool) -> Node {
    let entries = node.table().into_iter().flat_map(|table| &table.entries);
    let entries = entries.filter(|(key, _)| keep(key));
    let entries = entries.map(|(key, entry)| (key.clone(), entry.clone()));
    Node {
        value: Value::Table(Table {
            entries: entries.collect(),
        }),
        ..node.clone_shallow()
    }
}

/// Each limit in the table `node` at `key` that is no duration, also one that no check uses.
pub(crate) fn bad_limits(node: &Node, key: &str) -> impl Iterator<Item = Diagnostic> {
    let limits = ["limit", "case-limit"].into_iter();
    limits.filter_map(move |name| duration::fault_in(node, key, name))
}

/// The faults found so far, each once.
#[derive(Default)]
struct Faults(Vec<Diagnostic>);

impl Faults {
    fn add(&mut self, errors: &[DeError]) {
        for fault in errors.iter().map(hints::diagnostic) {
            if !self.0.contains(&fault) {
                self.0.push(fault);
            }
        }
    }

    fn fields<T: DeserializeOwned>(&mut self, node: &Node, key: &str) {
        let sink = Sink::default();
        check_fields::<T>(node, key, &sink);
        self.add(&sink.into_errors());
        self.0.extend(bad_limits(node, key));
    }

    /// Each file of `shelf` as a `T`, without the `inner` tables, whose entries are read alone.
    fn parts<T: DeserializeOwned>(
        &mut self,
        tree: &Node,
        shelf: Shelf,
        under: &str,
        inner: &[&str],
    ) {
        for (name, node) in named(tree, shelf) {
            let is_table = |key: &str| node.at(&[key]).is_some_and(|node| node.table().is_some());
            let part = only(node, |key| !(inner.contains(&key) && is_table(key)));
            self.fields::<T>(&part, &join_key(under, name));
        }
    }

    /// Each entry of the table `field` in a file, as a `T`.
    fn each<T: DeserializeOwned>(&mut self, file: &Node, key: &str, field: &str) {
        let entries = file.at(&[field]).and_then(Node::table);
        for (name, entry) in entries.into_iter().flat_map(|table| &table.entries) {
            self.fields::<T>(&entry.node, &join_key(&join_key(key, field), name));
        }
    }
}
