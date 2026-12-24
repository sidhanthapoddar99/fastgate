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
    /// The shared build that all of them took their tests from.
    pub(super) build: Option<usize>,
    pub(super) nodes: Vec<usize>,
    /// Others of its place stand alone over it.
    pub(super) more: bool,
}

/// The picture's nodes, once it is known which are folded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Folded {
    pub(super) scripts: Vec<usize>,
    /// The builds that served more than one target.
    pub(super) builds: Vec<usize>,
    /// The checks and tests, one place after the other: those that need scripts first, by their
    /// scripts and their build, then those with only a build, and in each place its fold last.
    pub(super) items: Vec<Item>,
    pub(super) folds: Vec<Fold>,
    /// Those of an earlier pass, which one line tells of.
    pub(super) reused: Vec<usize>,
}

impl Folded {
    /// The scripts it needs.
    pub(super) fn from<'a>(&'a self, graph: &'a Graph, item: Item) -> &'a [usize] {
        match item {
            Item::Node(at) => &graph.nodes[at].from,
            Item::Fold(at) => &self.folds[at].from,
        }
    }

    /// The scripts that it stands right behind. What took its tests from a shared build stands
    /// behind that.
    pub(super) fn behind<'a>(&'a self, graph: &'a Graph, item: Item) -> &'a [usize] {
        match self.build(graph, item) {
            Some(_) => &[],
            None => self.from(graph, item),
        }
    }

    /// The shared build it took its tests from.
    pub(super) fn build(&self, graph: &Graph, item: Item) -> Option<usize> {
        match item {
            Item::Node(at) => graph.nodes[at].build,
            Item::Fold(at) => self.folds[at].build,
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
    /// The rows of the scripts, checks, builds and tests together.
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
        let nodes = nodes.filter(|(_, node)| folds(node.column));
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

/// The scripts and the shared builds are few, and others stand behind them.
fn folds(column: Column) -> bool {
    matches!(column, Column::Checks | Column::Tests)
}

/// What the nodes of one place have in common, in the order of the places.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    /// It needs neither a script nor a shared build.
    free: bool,
    /// Nor does its build need one.
    no_script: bool,
    /// The scripts before it: those of its build, where it has one.
    first: Vec<usize>,
    /// Those with a build stand before the others.
    build: (bool, Option<usize>),
    column: Column,
    from: Vec<usize>,
}

impl Spot {
    fn of(graph: &Graph, at: usize) -> Self {
        let node = &graph.nodes[at];
        let sorted = |from: &[usize]| {
            let mut from = from.to_vec();
            from.sort_unstable();
            from
        };
        let first = sorted(&graph.nodes[node.build.unwrap_or(at)].from);
        Self {
            free: first.is_empty() && node.build.is_none(),
            no_script: first.is_empty(),
            first,
            build: (node.build.is_none(), node.build),
            column: node.column,
            from: sorted(&node.from),
        }
    }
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
    // By place: what needs nothing last, the others by their scripts and builds.
    let mut groups: BTreeMap<Spot, Vec<usize>> = BTreeMap::new();
    for at in rest {
        groups.entry(Spot::of(graph, *at)).or_default().push(*at);
    }
    let of = |column: Column| {
        let nodes = graph.nodes.iter().enumerate();
        let nodes = nodes.filter(|(_, node)| node.column == column);
        nodes.map(|(at, _)| at).collect::<Vec<_>>()
    };
    let mut folded = Folded {
        scripts: of(Column::Scripts),
        builds: of(Column::Builds),
        reused: reused.to_vec(),
        ..Folded::default()
    };
    for (spot, nodes) in groups {
        let key = key(graph, &spot);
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
            column: spot.column,
            from: spot.from,
            build: spot.build.1,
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
fn key(graph: &Graph, spot: &Spot) -> String {
    let name = |at: &usize| graph.nodes[*at].name.clone();
    // Two builds can have one name.
    let build = spot.build.1.map(|at| format!("{at} {}", name(&at)));
    let names = [spot.column.name().to_owned()].into_iter();
    let names: Vec<String> = names
        .chain(spot.from.iter().map(name))
        .chain(build)
        .collect();
    names.join("\n")
}
