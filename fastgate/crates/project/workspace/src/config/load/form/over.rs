//! What stands above every file: the `FASTGATE_*` variables, the flags and `--set`. A name in
//! `--set` is the one that the files have, with dots, and a check has its own name:
//! `api.unit.case-limit`.

use super::super::found::Found;
use super::super::global::retired_graph;
use super::super::{Layer, LayerKind, LoadOptions};
use crate::config::form::files::Shelf;
use crate::config::form::typed;
use crate::config::keys::options::{CONFIG_DIR, FlagValue, env_layer, named};
use crate::config::keys::set::{self, Set, bad_set};
use crate::config::tree::Node;
use crate::config::tree::merge::merge;
use fastgate_base::env::GRAPH_ENV;
use fastgate_diag::Diagnostic;

/// The keys of the project's own file.
const PROJECT: &[&str] = &[
    "min-version",
    "id",
    "checks",
    "gate",
    "merge",
    "vulnerabilities",
    "secrets",
    "quiet",
    "strict",
];

pub(super) struct Over {
    /// The values of the variables and the flags with a name of their own, lowest first.
    pub(crate) named: [Node; 2],
    /// Each `--set`, in order.
    sets: Vec<Set>,
    pub(crate) faults: Vec<Diagnostic>,
}

impl Over {
    pub(crate) fn new(options: &LoadOptions, found: &mut Found) -> Self {
        if let Some(value) = options.env.get(GRAPH_ENV) {
            found.report(retired_graph(GRAPH_ENV, Some(value)));
        }
        let mut faults = Vec::new();
        let mut flags = Node::empty_table();
        let mut sets = Vec::new();
        for flag in &options.flags {
            let read = match flag {
                FlagValue::Option { key, value } => named(&mut flags, key, value),
                FlagValue::Set(raw) => Set::parse(raw).map(|set| {
                    if set.key == "run-graph" {
                        found.report(retired_graph("--set run-graph", set.node.text()));
                    } else {
                        sets.push(set);
                    }
                }),
            };
            faults.extend(read.err().map(|fault| *fault));
        }
        Self {
            named: [env_layer(&options.env), flags],
            sets,
            faults,
        }
    }

    /// Takes out the folder of the machine's settings that each level names, the highest first.
    pub(crate) fn config_dirs(&mut self) -> Vec<Node> {
        let levels = self.named.iter_mut().rev();
        let named = levels.filter_map(|level| level.take(&[CONFIG_DIR.key]));
        named.map(|entry| entry.node).collect()
    }

    /// Puts every value over the merged files.
    pub(crate) fn put(&mut self, tree: &mut Node) {
        for level in &self.named {
            if level.is_empty_table() {
                continue;
            }
            let mut own = level.clone();
            own.source = tree.source.clone();
            self.faults.extend(typed::faults(&own));
            merge(tree, own);
        }
        for set in self.sets.iter().filter(|set| !set.is_reserve()) {
            match place(tree, &set.parts) {
                Ok(path) => {
                    let path: Vec<&str> = path.iter().map(String::as_str).collect();
                    let mut own = Node::empty_table();
                    set.put(&mut own, &path);
                    self.faults.extend(typed::faults(&own));
                    set.put(tree, &path);
                }
                Err(why) => self.faults.push(*bad_set(&set.key, &why)),
            }
        }
    }

    /// A reserve for this command alone. It has no place in a project, and no pass counts it.
    pub(crate) fn reserve(&mut self) -> Option<Layer> {
        let (tree, faults) = set::reserve(&self.sets);
        self.faults.extend(faults);
        (!tree.is_empty_table()).then_some(Layer {
            kind: LayerKind::Reserve,
            file: None,
            tree,
        })
    }
}

/// Where the parts of a name stand in the merged files.
fn place(tree: &Node, parts: &[String]) -> Result<Vec<String>, String> {
    let first = parts[0].as_str();
    if first == "secrets" {
        return Err("set `secrets` in the shared .fastgate/fastgate.yaml".into());
    }
    if PROJECT.contains(&first) || first == Shelf::Languages.name() {
        return Ok(parts.to_vec());
    }
    let shelf = Shelf::Boundaries.name();
    let Some(boundary) = tree.at(&[shelf, first]) else {
        return Err(format!(
            "`{first}` is no key of `fastgate.yaml` and no boundary"
        ));
    };
    let mut path = vec![shelf.to_owned(), first.to_owned()];
    if let [_, check, _, ..] = parts
        && let Some(group) = group_of(boundary, check)
    {
        path.push(group.to_owned());
    }
    path.extend(parts[1..].iter().cloned());
    Ok(path)
}

/// The table that holds the check `name` of a boundary, unless it is a key of the boundary itself.
fn group_of(boundary: &Node, name: &str) -> Option<&'static str> {
    if boundary.at(&["custom", name]).is_some() {
        return Some("custom");
    }
    let tests = boundary.at(&["test"]);
    let named = tests.is_some_and(|tests| tests.at(&[name]).is_some());
    // A boundary that names no group has one, `unit`.
    (named || (tests.is_none() && name == "unit")).then_some("test")
}
