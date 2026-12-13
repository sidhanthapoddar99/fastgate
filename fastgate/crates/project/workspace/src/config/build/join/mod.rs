//! Per-layer join rule resolver and explanation trails.
//!
//! Resolves settings from each file's own normalized tree (`Loaded.layers`), never from the
//! merged tree:
//! 1. Named tables (`[target.<name>]`) beat every wide table, in every file; highest naming file wins.
//! 2. Inside each file, the narrowest wide table wins (`<lang>.<category>` > `<lang>` > `<category>`).
//! 3. Across files, the highest file that sets anything wins (`BuiltIn < Global < Project < Extra < Local < Env < Flags`).
//! 4. `"project"` wins like any other value and yields no override (`None`).

mod settings;
mod threads;

pub use settings::{wide_budget_paths, wide_clippy_all_targets_paths, wide_clippy_no_deps_paths};
pub use threads::{is_wide_threads_key, names, wide_threads_paths};

use crate::config::keys::global::SHARED_SECTIONS;
use crate::config::load::{Layer, LayerKind};
use crate::config::tree::merge::{Policy, merge};
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Table, Value};
use serde::Serialize;

/// One value and where it was set, for `config explain <target> <key>`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Place {
    pub value: serde_json::Value,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub table: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// A value that lost to a higher layer, a narrower table, or a named target.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Loser {
    #[serde(flatten)]
    pub place: Place,
    pub reason: String,
}

/// The full resolution trail for one setting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trail {
    pub value: Option<serde_json::Value>,
    pub winner: Option<Place>,
    pub losers: Vec<Loser>,
    pub reason: Option<String>,
    pub built_in: Option<serde_json::Value>,
    pub in_pass_key: bool,
    pub in_group_key: bool,
}

/// Metadata for resolving one setting across layers.
pub struct Spec<'a> {
    pub named_path: Option<&'a [&'a str]>,
    /// Wide table paths, narrowest first.
    pub wide_paths: &'a [&'a [&'a str]],
    pub built_in: Option<serde_json::Value>,
    pub in_pass_key: bool,
    pub in_group_key: bool,
}

/// Logical precedence layers (lowest first), with `Project` + `Include` combined into one tree.
pub struct Resolver {
    layers: Vec<(LayerKind, Node)>,
}

impl Resolver {
    /// Builds logical layers from `Loaded.layers`, merging `Project` and `Include` into a single
    /// project layer and keeping only shared sections from `Global`.
    pub fn new(layers: &[Layer]) -> Self {
        let mut out: Vec<(LayerKind, Node)> = Vec::new();
        for layer in layers {
            match layer.kind {
                LayerKind::Reserve => {}
                LayerKind::Global => {
                    let shared = shared_only(&layer.tree);
                    out.push((LayerKind::Global, shared));
                }
                LayerKind::Project | LayerKind::Include => {
                    if let Some((_, proj)) =
                        out.last_mut().filter(|(k, _)| *k == LayerKind::Project)
                    {
                        let mut ignored = Vec::new();
                        merge(proj, layer.tree.clone(), Policy::Disjoint, &mut ignored);
                    } else {
                        out.push((LayerKind::Project, layer.tree.clone()));
                    }
                }
                LayerKind::Extra | LayerKind::Local | LayerKind::Env | LayerKind::Flags => {
                    out.push((layer.kind.clone(), layer.tree.clone()));
                }
            }
        }
        Self { layers: out }
    }

    /// Resolves one setting by the join rule, returning the winning tree node (if any file/env/flag
    /// spoke) and the complete explanation trail.
    pub fn resolve<'a>(&'a self, spec: &Spec<'_>) -> (Option<&'a Node>, Trail) {
        if let Some(named_path) = spec.named_path {
            let named = self.collect_named(named_path);
            if !named.is_empty() {
                return self.finish_named(named, spec);
            }
        }
        self.finish_wide(spec)
    }

    fn collect_named<'a>(&'a self, path: &[&str]) -> Vec<(usize, &'a Node)> {
        self.layers
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, tree))| Some((idx, tree.at(path)?)))
            .collect()
    }

    fn finish_named<'a>(
        &'a self,
        named: Vec<(usize, &'a Node)>,
        spec: &Spec<'_>,
    ) -> (Option<&'a Node>, Trail) {
        let named_path = spec.named_path.unwrap_or(&[]);
        let (_, win_node) = *named.last().expect("non-empty named");
        let winner = node_place(win_node, named_path);
        let mut losers = Vec::new();
        for &(_, node) in named[..named.len() - 1].iter().rev() {
            losers.push(Loser {
                place: node_place(node, named_path),
                reason: "a higher file names this target".into(),
            });
        }
        for (_, tree) in self.layers.iter().rev() {
            for &wide_path in spec.wide_paths {
                if let Some(node) = tree.at(wide_path) {
                    losers.push(Loser {
                        place: node_place(node, wide_path),
                        reason: "a named target beats every wide table".into(),
                    });
                }
            }
        }
        (Some(win_node), make_trail(winner, losers, spec))
    }

    fn finish_wide<'a, 's>(&'a self, spec: &Spec<'s>) -> (Option<&'a Node>, Trail) {
        type WideHit<'n, 'p> = (usize, &'p [&'p str], &'n Node);
        let mut by_layer: Vec<(usize, Vec<WideHit<'a, 's>>)> = Vec::new();
        for (layer_idx, (_, tree)) in self.layers.iter().enumerate() {
            let entries: Vec<_> = spec
                .wide_paths
                .iter()
                .enumerate()
                .filter_map(|(rank, &path)| Some((rank, path, tree.at(path)?)))
                .collect();
            if !entries.is_empty() {
                by_layer.push((layer_idx, entries));
            }
        }
        let Some((_, win_entries)) = by_layer.pop() else {
            return built_in_trail(spec);
        };
        let (win_rank, win_path, win_node) = win_entries[0];
        let winner = node_place(win_node, win_path);
        let mut losers: Vec<_> = win_entries[1..]
            .iter()
            .map(|&(_, path, node)| Loser {
                place: node_place(node, path),
                reason: "narrower table in the same file wins".into(),
            })
            .collect();
        for (_, entries) in by_layer.into_iter().rev() {
            for (rank, path, node) in entries {
                let reason = if rank < win_rank {
                    "a higher file wins, even through a wider table"
                } else {
                    "a higher file wins"
                };
                losers.push(Loser {
                    place: node_place(node, path),
                    reason: reason.into(),
                });
            }
        }
        (Some(win_node), make_trail(winner, losers, spec))
    }
}

fn make_trail(winner: Place, losers: Vec<Loser>, spec: &Spec<'_>) -> Trail {
    let reason = losers.first().map(|l| l.reason.clone());
    Trail {
        value: Some(winner.value.clone()),
        winner: Some(winner),
        losers,
        reason,
        built_in: spec.built_in.clone(),
        in_pass_key: spec.in_pass_key,
        in_group_key: spec.in_group_key,
    }
}

fn built_in_trail<'a>(spec: &Spec<'_>) -> (Option<&'a Node>, Trail) {
    let winner = spec.built_in.as_ref().map(|v| Place {
        value: v.clone(),
        file: None,
        line: None,
        column: None,
        table: None,
        source: Some("built-in".into()),
    });
    let trail = Trail {
        value: spec.built_in.clone(),
        winner,
        losers: Vec::new(),
        reason: None,
        built_in: spec.built_in.clone(),
        in_pass_key: spec.in_pass_key,
        in_group_key: spec.in_group_key,
    };
    (None, trail)
}

fn node_place(node: &Node, canonical_path: &[&str]) -> Place {
    let table_and_key = node
        .original_key
        .clone()
        .unwrap_or_else(|| canonical_path.join("."));
    let table = format_table_key(&table_and_key);
    let value = node_to_json(&node.value);
    match &node.source {
        Source::File { file, line, column } => Place {
            value,
            file: Some(file.display().to_string()),
            line: Some(*line as usize),
            column: Some(*column as usize),
            table: Some(table),
            source: None,
        },
        Source::Env { var } => Place {
            value,
            file: None,
            line: None,
            column: None,
            table: Some(table),
            source: Some(format!("env {var}")),
        },
        Source::Flag { flag } => Place {
            value,
            file: None,
            line: None,
            column: None,
            table: Some(table),
            source: Some(format!("flag {flag}")),
        },
        Source::Default => Place {
            value,
            file: None,
            line: None,
            column: None,
            table: None,
            source: Some("built-in".into()),
        },
    }
}

fn format_table_key(dotted: &str) -> String {
    match dotted.rsplit_once('.') {
        Some((table, field)) => format!("[{table}] {field}"),
        None => dotted.to_owned(),
    }
}

fn node_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::String(s) => serde_json::json!(s),
        Value::Integer(n) => serde_json::json!(n),
        Value::Float(f) => serde_json::json!(f),
        Value::Bool(b) => serde_json::json!(b),
        Value::Datetime(d) => serde_json::json!(d),
        Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(|i| node_to_json(&i.value)).collect())
        }
        Value::Table(t) => serde_json::Value::Object(
            t.entries
                .iter()
                .map(|(k, e)| (k.clone(), node_to_json(&e.node.value)))
                .collect(),
        ),
    }
}

fn shared_only(global: &Node) -> Node {
    let mut out = Node::new(Value::Table(Table::default()), Source::Default);
    if let (Value::Table(src), Value::Table(dst)) = (&global.value, &mut out.value) {
        for (k, e) in &src.entries {
            if SHARED_SECTIONS.contains(&k.as_str()) {
                dst.entries.insert(k.clone(), e.clone());
            }
        }
    }
    out
}
