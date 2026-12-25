//! What stands above every file: the `FASTGATE_*` variables, the flags and `--set`. A name in
//! `--set` is the one that the files have, with dots, and a check has its own name:
//! `api.unit.case-limit`.

use super::super::{Layer, LayerKind, LoadOptions};
use crate::config::form::files::Shelf;
use crate::config::form::typed;
use crate::config::keys::options::{CONFIG_DIR, FlagValue, TIER, Words, env_layer, named};
use crate::config::keys::set::{bad_set, split_key};
use crate::config::tree::merge::{Policy, merge};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_diag::{Diagnostic, codes};

/// The keys of the project's own file.
const PROJECT: &[&str] = &[
    "min-version",
    "id",
    "checks",
    "gate",
    "merge",
    "vulnerabilities",
    "quiet",
    "strict",
];

/// The machine's reserve, and the parts of it that one command may change.
const RESERVE: &str = "reserve";
const RESERVE_PARTS: &[&str] = &["cpu", "memory", "memory-floor"];

pub(super) struct Over {
    /// The values of the variables and the flags with a name of their own, lowest first.
    pub(crate) named: [Node; 2],
    /// Each `--set`, in order: the parts of its name, and its value.
    sets: Vec<(String, Vec<String>, Node)>,
    pub(crate) faults: Vec<Diagnostic>,
}

impl Over {
    pub(crate) fn new(options: &LoadOptions) -> Self {
        let (env, mut faults) = env_layer(&options.env, Words::New);
        let mut flags = Node::empty_table();
        let mut sets = Vec::new();
        for flag in &options.flags {
            match flag {
                FlagValue::Option { key, value } => {
                    named(&mut flags, (key, value), Words::New, &mut faults);
                }
                FlagValue::Set(raw) => match set(raw) {
                    Ok(set) => sets.push(set),
                    Err(fault) => faults.push(*fault),
                },
            }
        }
        let mut over = Self {
            named: [env, flags],
            sets,
            faults,
        };
        over.tiers();
        over
    }

    /// The tiers went with the old form. A word that did nothing would hide that other tests run.
    fn tiers(&mut self) {
        let path: Vec<&str> = TIER.split('.').collect();
        for tree in &mut self.named {
            let Some(entry) = tree.take(&path) else {
                continue;
            };
            tree.take(&path[..1]);
            let name = match &entry.key_source {
                Source::Env { var } => var.clone(),
                _ => "--tier".to_owned(),
            };
            let why = format!("`{name}` can't be used here: this project's config has no tiers");
            let hint = "name the group of tests, such as `fastgate run api.slow`; one with `when: \
                        asked` runs only when it is named";
            self.faults
                .push(Diagnostic::error(&codes::cli::USAGE, why).note(hint));
        }
    }

    /// The folder of the machine's settings that each level names, the highest first.
    pub(crate) fn machine_layers(&mut self) -> Vec<Layer> {
        let kinds = [LayerKind::Flags, LayerKind::Env];
        let levels = self.named.iter_mut().rev().zip(kinds);
        let layers = levels.filter_map(|(level, kind)| {
            let entry = level.take(&[CONFIG_DIR.key])?;
            let mut tree = Node::empty_table();
            tree.put(&[CONFIG_DIR.key], entry);
            Some(Layer {
                kind,
                file: None,
                tree,
            })
        });
        layers.collect()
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
            merge(tree, own, Policy::Over, &mut Vec::new());
        }
        for (key, parts, node) in &self.sets {
            if parts[0] == RESERVE {
                continue;
            }
            match place(tree, parts) {
                Ok(path) => {
                    let path: Vec<&str> = path.iter().map(String::as_str).collect();
                    let entry = Entry {
                        key_source: node.source.clone(),
                        node: node.clone(),
                    };
                    let mut own = Node::empty_table();
                    own.put(&path, entry.clone());
                    self.faults.extend(typed::faults(&own));
                    tree.put(&path, entry);
                }
                Err(why) => self.faults.push(*bad_set(key, &why)),
            }
        }
    }

    /// A reserve for this command alone. It has no place in a project, and no pass counts it.
    pub(crate) fn reserve(&mut self) -> Option<Layer> {
        let mut tree = Node::empty_table();
        for (key, parts, node) in &self.sets {
            let [first, field] = parts.as_slice() else {
                continue;
            };
            if first != RESERVE {
                continue;
            }
            if !RESERVE_PARTS.contains(&field.as_str()) {
                let why =
                    format!("`{key}` belongs to the computer; set it in the home's fastgate.yaml");
                self.faults.push(*bad_set(key, &why));
                continue;
            }
            let mut node = node.clone();
            if let Some(text) = node.written.take() {
                node.value = Value::String(text);
            }
            let key_source = node.source.clone();
            tree.put(&[first, field], Entry { key_source, node });
        }
        (!tree.is_empty_table()).then_some(Layer {
            kind: LayerKind::Reserve,
            file: None,
            tree,
        })
    }
}

/// One `--set <key>=<value>`.
fn set(raw: &str) -> fastgate_diag::Result<(String, Vec<String>, Node)> {
    let Some((key, value)) = raw.split_once('=') else {
        // The text may be a value on its own, so it is not repeated.
        let why = "expected `<key>=<value>`, such as `--set checks.case-limit=10s`";
        return Err(bad_set("", why));
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(bad_set(key, "key before `=` is empty"));
    }
    let parts = split_key(key).map_err(|why| bad_set(key, &why))?;
    let source = Source::Flag {
        flag: format!("--set {raw}"),
    };
    Ok((key.to_owned(), parts, scalar(value.trim(), source)))
}

/// A value as YAML reads one without quotes.
fn scalar(text: &str, source: Source) -> Node {
    let value = match text {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => match text.parse() {
            Ok(number) => Value::Integer(number),
            Err(_) => return Node::new(Value::String(text.to_owned()), source),
        },
    };
    let mut node = Node::new(value, source);
    node.written = Some(text.to_owned());
    node
}

/// Where the parts of a name stand in the merged files.
fn place(tree: &Node, parts: &[String]) -> Result<Vec<String>, String> {
    let first = parts[0].as_str();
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
