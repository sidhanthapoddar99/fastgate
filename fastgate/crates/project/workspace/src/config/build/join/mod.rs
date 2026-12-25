//! Per-layer join rule resolver and explanation trails.
//!
//! Resolves settings from each file's own normalized tree (`Loaded.layers`), never from the
//! merged tree:
//! 1. A target beats its boundary and both beat every wide table. The highest naming file wins.
//! 2. Inside each file, the narrowest wide table wins (`<lang>.<category>` > `<lang>` > `<category>`).
//! 3. Across files, the highest file that sets anything wins (`BuiltIn < Global < Project < Extra < Local < Env < Flags`).
//! 4. `"project"` wins like any other value and yields no override (`None`).

mod parallel;
mod settings;

pub use parallel::{
    is_wide_parallel_key, names, reads_table, runs_tests, tables_meet, wide_parallel_paths,
    wide_parallel_tables,
};
pub use settings::{wide_budget_paths, wide_clippy_all_targets_paths, wide_clippy_no_deps_paths};

use crate::config::load::{Layer, LayerKind, shared};
use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value};
use serde::Serialize;
use std::borrow::Cow;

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
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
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
#[derive(Default)]
pub struct Spec<'a> {
    pub named_path: Option<&'a [&'a str]>,
    /// Wide table paths, narrowest first.
    pub wide_paths: &'a [&'a [&'a str]],
    pub built_in: Option<serde_json::Value>,
    pub in_pass_key: bool,
    pub in_group_key: bool,
}

/// Logical precedence layers (lowest first), with `Project` + `Include` grouped into one logical
/// layer without cloning their trees.
pub struct Resolver<'a> {
    layers: Vec<(LayerKind, Vec<Cow<'a, Node>>)>,
}

fn layer_at<'n>(trees: &'n [Cow<'_, Node>], path: &[&str]) -> Option<&'n Node> {
    trees.iter().find_map(|tree| tree.at(path))
}

impl<'l> Resolver<'l> {
    /// Builds logical layers from `Loaded.layers`, grouping `Project` and `Include` into a single
    /// project layer, one person's local files into another, and keeping only shared sections from `Global`.
    pub fn new(layers: &'l [Layer]) -> Self {
        let mut out: Vec<(LayerKind, Vec<Cow<'l, Node>>)> = Vec::new();
        for layer in layers {
            match layer.kind {
                LayerKind::Reserve => {}
                LayerKind::Global => {
                    out.push((LayerKind::Global, vec![Cow::Owned(shared(&layer.tree))]));
                }
                LayerKind::Project | LayerKind::Include | LayerKind::Local => {
                    let kind = match layer.kind {
                        LayerKind::Local => LayerKind::Local,
                        _ => LayerKind::Project,
                    };
                    if let Some((_, part)) = out.last_mut().filter(|(k, _)| *k == kind) {
                        part.push(Cow::Borrowed(&layer.tree));
                    } else {
                        out.push((kind, vec![Cow::Borrowed(&layer.tree)]));
                    }
                }
                LayerKind::Extra | LayerKind::Env | LayerKind::Flags => {
                    out.push((layer.kind.clone(), vec![Cow::Borrowed(&layer.tree)]));
                }
            }
        }
        Self { layers: out }
    }

    /// Resolves one setting by the join rule, returning the winning tree node (if any file/env/flag
    /// spoke) and the complete explanation trail.
    pub fn resolve<'a>(&'a self, spec: &Spec<'_>) -> (Option<&'a Node>, Trail) {
        let Some(named_path) = spec.named_path else {
            return self.finish_wide(spec);
        };
        let mut winner = None;
        let mut losers = Vec::new();
        self.named(
            named_path,
            &mut winner,
            &mut losers,
            "a higher file names this target",
        );
        let wide_reason = if winner.is_some() {
            "a named target beats every wide table"
        } else {
            "a boundary beats every wide table"
        };
        if let ["target", target, field] = named_path
            && let Some(boundary) = self.boundary(target)
        {
            let reason = if winner.is_some() {
                "a target overrides its boundary"
            } else {
                "a higher file names this boundary"
            };
            self.named(
                &["boundary", boundary, field],
                &mut winner,
                &mut losers,
                reason,
            );
        }
        let Some((node, place)) = winner else {
            return self.finish_wide(spec);
        };
        self.wide_losers(spec, &mut losers, wide_reason);
        (Some(node), make_trail(place, losers, spec))
    }

    fn wide_losers(&self, spec: &Spec<'_>, losers: &mut Vec<Loser>, reason: &str) {
        for (_, trees) in self.layers.iter().rev() {
            for &path in spec.wide_paths {
                if let Some(node) = layer_at(trees, path) {
                    losers.push(Loser {
                        place: node_place(node, path),
                        reason: reason.into(),
                    });
                }
            }
        }
    }

    fn boundary(&self, target: &str) -> Option<&str> {
        let mut layers = self.layers.iter().rev();
        let declaration =
            layers.find_map(|(_, trees)| layer_at(trees, &["target", target, "boundary"]))?;
        match &declaration.value {
            Value::String(name) => Some(name),
            _ => None,
        }
    }

    fn named<'a>(
        &'a self,
        path: &[&str],
        winner: &mut Option<(&'a Node, Place)>,
        losers: &mut Vec<Loser>,
        reason: &str,
    ) {
        for node in self
            .layers
            .iter()
            .rev()
            .filter_map(|(_, trees)| layer_at(trees, path))
        {
            let place = node_place(node, path);
            if winner.is_some() {
                losers.push(Loser {
                    place,
                    reason: reason.into(),
                });
            } else {
                *winner = Some((node, place));
            }
        }
    }

    fn finish_wide<'a, 's>(&'a self, spec: &Spec<'s>) -> (Option<&'a Node>, Trail) {
        type WideHit<'n, 'p> = (usize, &'p [&'p str], &'n Node);
        let mut by_layer: Vec<(usize, Vec<WideHit<'a, 's>>)> = Vec::new();
        for (layer_idx, (_, trees)) in self.layers.iter().enumerate() {
            let entries: Vec<_> = spec
                .wide_paths
                .iter()
                .enumerate()
                .filter_map(|(rank, &path)| Some((rank, path, layer_at(trees, path)?)))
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
    let value = node.to_json();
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
