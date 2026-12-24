//! Which nodes of a large graph stand alone, and which are one line with a count. What is folded
//! together has the same place in the picture: one column, and the same scripts before it.

use crate::model::graph::{Column, Graph, State};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The key of the fold of the reused ones, which a run has once.
pub(super) const REUSED: &str = "reused";

/// What stands in one place of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Node(usize),
    /// A place in [`Folded::folds`].
    Fold(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fold {
    pub(super) key: String,
    pub(super) column: Column,
    /// The scripts that all of its nodes need.
    pub(super) from: Vec<usize>,
    pub(super) nodes: Vec<usize>,
    /// Others of its place stand alone over it.
    pub(super) more: bool,
}

/// The picture's nodes, once it is known which are folded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Folded {
    pub(super) scripts: Vec<usize>,
    /// The checks and tests, one place after the other: those that need scripts first, by their
    /// scripts, and in each place its fold last.
    pub(super) items: Vec<Item>,
    pub(super) folds: Vec<Fold>,
    /// Those of an earlier pass, which one line tells of.
    pub(super) reused: Vec<usize>,
}

impl Folded {
    pub(super) fn from<'a>(&'a self, graph: &'a Graph, item: Item) -> &'a [usize] {
        match item {
            Item::Node(at) => &graph.nodes[at].from,
            Item::Fold(at) => &self.folds[at].from,
        }
    }

    pub(super) fn column(&self, graph: &Graph, item: Item) -> Column {
        match item {
            Item::Node(at) => graph.nodes[at].column,
            Item::Fold(at) => self.folds[at].column,
        }
    }
}

/// What the picture may take, and what of it a person chose.
pub(super) struct Wanted<'a> {
    /// The rows of the scripts, checks and tests together.
    pub(super) rows: usize,
    /// The node a person chose, which never hides.
    pub(super) chosen: Option<usize>,
    /// Whether they opened the fold of this key.
    pub(super) is_open: &'a dyn Fn(&str) -> bool,
}

/// Folds as few nodes as fit the rows. `height`: the rows that a folded graph takes.
pub(super) fn folded(
    graph: &Graph,
    wanted: &Wanted<'_>,
    height: impl Fn(&Folded) -> usize,
) -> Folded {
    let all = |reused_apart: bool| {
        let nodes = graph.nodes.iter().enumerate();
        let nodes = nodes.filter(|(_, node)| node.column != Column::Scripts);
        nodes.partition::<Vec<_>, _>(|(_, n)| reused_apart && n.state == State::Reused)
    };
    // While the run goes on every node keeps its place, also one that a pass answered, as long as
    // there is room. A run that reused everything has nothing else to show.
    let everything = arranged(graph, wanted, (&places(&all(false).1), &[]), usize::MAX);
    let only_reused = all(true).1.is_empty();
    if (graph.goes_on || only_reused) && height(&everything) <= wanted.rows {
        return everything;
    }
    let (reused, rest) = all(!only_reused && !(wanted.is_open)(REUSED));
    let (reused, rest) = (places(&reused), places(&rest));
    let with = |alone: usize| arranged(graph, wanted, (&rest, &reused), alone);
    // The most of them that may stand alone, with those that always do.
    let always = rest
        .iter()
        .filter(|at| rank(graph, wanted.chosen, **at).0 < FAILED);
    let least = always.count() + usize::from(rest.iter().any(|at| is_red(graph, *at)));
    let (mut fits, mut over) = (least, rest.len() + 1);
    while fits + 1 < over {
        let middle = usize::midpoint(fits, over);
        match height(&with(middle)) <= wanted.rows {
            true => fits = middle,
            false => over = middle,
        }
    }
    with(fits)
}

fn places<T>(nodes: &[(usize, T)]) -> Vec<usize> {
    nodes.iter().map(|(at, _)| *at).collect()
}

/// The graph with the first `alone` of `rest` standing alone, by what a person looks for first.
fn arranged(
    graph: &Graph,
    wanted: &Wanted<'_>,
    (rest, reused): (&[usize], &[usize]),
    alone: usize,
) -> Folded {
    let mut ranked = rest.to_vec();
    ranked.sort_by_key(|at| rank(graph, wanted.chosen, *at));
    let mut stands: Vec<bool> = vec![false; graph.nodes.len()];
    for at in ranked.iter().take(alone) {
        stands[*at] = true;
    }
    // By place: what needs no script last, the others by their scripts.
    let mut groups: BTreeMap<(bool, Vec<usize>, Column), Vec<usize>> = BTreeMap::new();
    for at in rest {
        let node = &graph.nodes[*at];
        let mut from = node.from.clone();
        from.sort_unstable();
        let place = (from.is_empty(), from, node.column);
        groups.entry(place).or_default().push(*at);
    }
    let scripts = graph.nodes.iter().enumerate();
    let scripts = scripts.filter(|(_, node)| node.column == Column::Scripts);
    let mut folded = Folded {
        scripts: scripts.map(|(at, _)| at).collect(),
        reused: reused.to_vec(),
        ..Folded::default()
    };
    for ((_, from, column), nodes) in groups {
        let key = key(graph, column, &from);
        let hidden: Vec<usize> = nodes.iter().copied().filter(|at| !stands[*at]).collect();
        // One node takes the line that its fold would.
        if hidden.len() < 2 || (wanted.is_open)(&key) {
            folded.items.extend(nodes.into_iter().map(Item::Node));
            continue;
        }
        let shown = nodes.iter().filter(|at| stands[**at]);
        folded.items.extend(shown.map(|at| Item::Node(*at)));
        folded.items.push(Item::Fold(folded.folds.len()));
        folded.folds.push(Fold {
            key,
            column,
            from,
            more: hidden.len() < nodes.len(),
            nodes: hidden,
        });
    }
    folded
}

fn is_red(graph: &Graph, at: usize) -> bool {
    graph.nodes[at].state == State::Failed
}

/// The rank of what is red. What stands before it, and the first that is red, stand alone in a
/// box of any size.
const FAILED: u8 = 2;

/// Smaller stands alone sooner: what a person chose, what set the end, what is red, that which
/// blocked others first, or was stopped. Then the longest. While the run goes on, what is at work
/// comes first and then what is still to come, each in the run's order, so the picture moves on
/// only as targets end.
fn rank(graph: &Graph, chosen: Option<usize>, at: usize) -> (u8, Reverse<u64>, usize) {
    let node = &graph.nodes[at];
    let tier = match node.state {
        _ if chosen == Some(at) => 0,
        _ if graph.last.is_some_and(|last| last.node == at) => 1,
        State::Failed => FAILED,
        state if state.stands_out() => 3,
        State::Running | State::Building => 4,
        State::Ready | State::Waiting => 5,
        _ => 6,
    };
    let longest = match graph.goes_on {
        _ if !node.blocked.is_empty() || !node.after.is_empty() => u64::MAX,
        true => 0,
        false => node.ms.unwrap_or(0),
    };
    (tier, Reverse(longest), at)
}

/// What names a place in the picture for as long as the run is shown.
fn key(graph: &Graph, column: Column, from: &[usize]) -> String {
    let names = from.iter().map(|at| graph.nodes[*at].name.as_str());
    let names: Vec<&str> = std::iter::once(column.name()).chain(names).collect();
    names.join("\n")
}
