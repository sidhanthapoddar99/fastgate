//! The picture of a run as a graph: which work led to which. In columns from left to right where
//! they fit, else as a tree. The details of a run, the page Now and the opened run all draw this
//! one, so they agree on what stands where and what the mouse finds there.

mod columns;
mod fold;
mod label;
mod notes;
mod pen;
mod tip;
mod tree;
mod wires;

use crate::cx::Cx;
use crate::model::graph::{Graph, Source};
use crate::pages::said::{Does, Hint, Said};
use fold::{Folded, Item, REUSED, Wanted};
use pen::{Pen, Place};
use ratatui::text::Line;
use std::ops::Range;
pub(crate) use tip::{Subject, tip};

/// The rows of nodes that a box which scrolls gives the picture before it folds some of them.
pub(crate) const ROWS: usize = 24;
/// The fewest it is laid out for. A smaller box shows a part of it.
const LEAST: usize = 5;
/// The fewest cells of a line for columns. A narrower box always has the tree, so the picture does
/// not change its form with the words in it.
const COLUMNS: u16 = 70;

/// What is drawn: the graph, and which of its nodes are folded.
struct Sheet<'a> {
    cx: &'a Cx<'a>,
    graph: &'a Graph,
    folded: &'a Folded,
    /// Whether a target with a build of its own says how long that took.
    phases: bool,
}

impl<'a> Sheet<'a> {
    fn of(cx: &'a Cx<'a>, graph: &'a Graph, folded: &'a Folded) -> Self {
        Self {
            cx,
            graph,
            folded,
            phases: false,
        }
    }

    fn with_phases(&self, phases: bool) -> Self {
        Self { phases, ..*self }
    }
}

/// How the picture is asked for.
pub(crate) struct Asked<'a> {
    pub(crate) width: u16,
    /// The most rows, its notes included, unless a person opened a fold.
    pub(crate) rows: usize,
    /// The node a person chose.
    pub(crate) chosen: Option<usize>,
    /// The run, by which the opened folds are kept.
    pub(crate) run: &'a str,
}

/// What stands in some cells of the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum On {
    Node(usize),
    /// Several in one line, and the name of what shows each of them.
    Fold {
        key: String,
        nodes: Vec<usize>,
    },
}

pub(crate) struct Picture {
    pub(crate) lines: Vec<Line<'static>>,
    /// The line, the cells in it and what stands there.
    pub(crate) places: Vec<(usize, Range<u16>, On)>,
}

impl Picture {
    pub(crate) fn of(cx: &Cx<'_>, graph: &Graph, asked: &Asked<'_>) -> Self {
        let width = usize::from(asked.width);
        let notes = notes::lines(cx, graph, (asked.width, asked.rows));
        let is_open = |key: &str| cx.scope.shape.is_open(asked.run, key);
        // A row for the names of the columns, and one for the reused ones where there are any.
        let rows = asked.rows.max(LEAST).saturating_sub(notes.len());
        let wanted = Wanted {
            rows: rows.max(2),
            chosen: asked.chosen,
            is_open: &is_open,
        };
        let reused = |folded: &Folded| usize::from(!folded.reused.is_empty());
        let wide = (asked.width >= COLUMNS).then(|| {
            fold::folded(graph, &wanted, |folded| {
                1 + columns::height(graph, folded) + reused(folded)
            })
        });
        let fits = wide.and_then(|wide| {
            let fit = columns::Fit::of(&Sheet::of(cx, graph, &wide), width)?;
            Some((fit, wide))
        });
        let mut pen = Pen::default();
        let folded = match fits {
            Some((fit, wide)) => {
                fit.draw(&Sheet::of(cx, graph, &wide), &mut pen);
                wide
            }
            None => {
                let slim = fold::folded(graph, &wanted, |folded| {
                    tree::height(graph, folded) + reused(folded)
                });
                tree::draw(&Sheet::of(cx, graph, &slim), width, &mut pen);
                slim
            }
        };
        if !folded.reused.is_empty() {
            let line = notes::reused(&Sheet::of(cx, graph, &folded), width);
            pen.place(Place::Reused, line.spans);
            pen.end();
        }
        let on = |place| match place {
            Place::Item(Item::Node(at)) => On::Node(at),
            Place::Item(Item::Fold(at)) => On::Fold {
                key: folded.folds[at].key.clone(),
                nodes: folded.folds[at].nodes.clone(),
            },
            Place::Reused => On::Fold {
                key: REUSED.to_owned(),
                nodes: folded.reused.clone(),
            },
        };
        let places = pen.places.into_iter();
        let places = places
            .map(|(line, cells, place)| (line, cells, on(place)))
            .collect();
        let mut lines = pen.lines;
        lines.extend(notes);
        Self { lines, places }
    }

    /// The place of a node, when it stands alone.
    pub(crate) fn place_of(&self, node: usize) -> Option<usize> {
        let mut places = self.places.iter();
        places.position(|(.., on)| *on == On::Node(node))
    }
}

/// The picture with what each node says and does under the mouse. `run`: its ID. `size`: the
/// cells of a line, and the most rows.
pub(crate) fn said(
    cx: &Cx<'_>,
    of: (&Graph, &Subject<'_>),
    (run, size): (&str, (u16, usize)),
) -> Said {
    let asked = Asked {
        width: size.0,
        rows: size.1,
        chosen: None,
        run,
    };
    let picture = Picture::of(cx, of.0, &asked);
    let hint = |(line, cells, on): (usize, Range<u16>, On)| Hint {
        stands_out: true,
        does: match &on {
            On::Fold { key, .. } => Some(Does::Unfolds {
                run: run.to_owned(),
                key: key.clone(),
            }),
            On::Node(at) => opens(of, *at, run),
        },
        ..Hint::part(line..line + 1, cells, tip(cx, of, &on))
    };
    Said {
        lines: picture.lines,
        hints: picture.places.into_iter().map(hint).collect(),
    }
}

/// A run that ended opens at the target of the node. One that goes on has nothing to open.
fn opens((graph, of): (&Graph, &Subject<'_>), at: usize, run: &str) -> Option<Does> {
    let (Subject::Ended(..), Source::Target(_)) = (of, graph.nodes[at].source) else {
        return None;
    };
    Some(Does::Opens {
        run: run.to_owned(),
        target: graph.nodes[at].name.clone(),
    })
}

#[cfg(test)]
mod tests;
