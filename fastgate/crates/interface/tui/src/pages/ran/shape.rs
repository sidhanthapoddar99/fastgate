//! The picture of a run in its details: its time line, or the graph of which work led to which.
//! The title names both. The open one is marked, and a click or `v` shows the other.

use super::live;
use crate::cx::Cx;
use crate::fmt;
use crate::model::graph::{of_doing, of_run};
use crate::model::shape::Shows;
use crate::pages::graph::{self, ROWS, Subject};
use crate::pages::opened;
use crate::pages::said::{Does, Said, Tip};
use crate::theme::Role;
use crate::widgets::{details, tabs, wrapped};
use fastgate_status::{CommandRun, Running};
use ratatui::text::{Line, Span};

/// The name of the graph, in the details and in the opened run.
pub(crate) const GRAPH: &str = "Graph";
/// Of the time line of a run that ended.
pub(crate) const TIME_LINE: &str = "Time line";
/// Of the list of targets of a run that goes on, which has no time line yet.
const NOW: &str = "What runs now";

/// Why a run has no graph.
pub(crate) const NO_RECORD: &str = "Nothing is recorded of what the targets of this run needed: \
                                    fastgate keeps it from 0.7.3 on. Here is its time line.";

/// The same in one line of a small box.
pub(crate) const NO_RECORD_SHORT: &str = "This run recorded no graph. This is its time line.";

/// The words of the two pictures, and what a click on each does. The key stands behind them.
pub(crate) fn title(cx: &Cx<'_>, first: &'static str) -> (Vec<Span<'static>>, Vec<Shape>) {
    let shown = cx.scope.shape.shows;
    let names = Shows::ALL.map(|one| (one, if one == Shows::Graph { GRAPH } else { first }));
    let (mut spans, cells) = tabs::row(cx.theme, names.map(|(one, name)| (name, one == shown)));
    spans.extend([Span::raw(" "), Span::styled("v", cx.theme.bold())]);
    let shapes = names.into_iter().zip(cells);
    let shapes = shapes.map(|((shows, _), cells)| Shape { shows, cells });
    (spans, shapes.collect())
}

/// A picture that the title names, and its cells there.
pub(crate) struct Shape {
    pub(crate) shows: Shows,
    pub(crate) cells: std::ops::Range<u16>,
}

fn tip_of(shows: Shows) -> Tip {
    let says = match shows {
        Shows::TimeLine => "When each target ran, and what its time went into.",
        Shows::Graph => "Which script led to which check or test, and what set the end.",
    };
    Tip::new("The picture of a run").fact("Shows", says)
}

/// An empty line, which becomes a rule, and the title.
fn headed(cx: &Cx<'_>, first: &'static str) -> Said {
    let (spans, shapes) = title(cx, first);
    let mut said = Said::default();
    said.add([Line::default()]);
    let parts = shapes
        .iter()
        .map(|shape| (shape.cells.clone(), tip_of(shape.shows)));
    said.parts(details::titled(spans), parts);
    for (hint, shape) in said.hints.iter_mut().zip(shapes) {
        hint.does = Some(Does::Shows(shape.shows));
    }
    said
}

/// Of a run that ended.
pub(super) fn ended(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Said {
    let mut said = headed(cx, TIME_LINE);
    if cx.scope.shape.shows == Shows::Graph {
        let targets = crate::app::opened::targets_of(run);
        if let Some(graph) = of_run(run, &targets) {
            let of = Subject::Ended(run, &targets);
            said.join(graph::said(cx, (&graph, &of), (&run.id, (width, ROWS))));
            return said;
        }
        said.add(wrapped(cx.theme, Role::Dim, NO_RECORD, width));
    }
    said.join(opened::scrolled(cx, run, width));
    said
}

/// Of a run that goes on. `column`: the cells of the names of the facts.
pub(crate) fn doing(cx: &Cx<'_>, run: &Running, place: (u16, u16)) -> Said {
    let mut said = headed(cx, NOW);
    said.join(untitled(cx, run, place, ROWS));
    said
}

/// The same in a box that has so few `rows` that it does not scroll, so without a title.
pub(crate) fn brief(
    cx: &Cx<'_>,
    run: &Running,
    (width, column): (u16, u16),
    rows: usize,
) -> Vec<Line<'static>> {
    let mut lines = untitled(cx, run, (width, column), rows).lines;
    let is_graph = cx.scope.shape.shows == Shows::Graph;
    if let Some(more) = (lines.len() + 1)
        .checked_sub(rows)
        .filter(|n| *n > 1 && is_graph)
    {
        lines.truncate(rows.saturating_sub(1));
        let more = fmt::count(more as u64, "more line", "more lines");
        let text = format!(" … {more} in a larger window");
        lines.push(Line::from(cx.theme.span(Role::Dim, text)));
    }
    lines.truncate(rows);
    lines
}

fn untitled(cx: &Cx<'_>, run: &Running, (width, column): (u16, u16), rows: usize) -> Said {
    let targets = run.targets.as_deref().unwrap_or_default();
    match cx.scope.shape.shows {
        Shows::TimeLine => live::listed(cx, targets, cx.now_ms, (width, column)),
        Shows::Graph => {
            let graph = of_doing(targets, &run.steps, cx.now_ms);
            let of = Subject::Doing(targets, cx.now_ms);
            graph::said(cx, (&graph, &of), (&run.run, (width, rows)))
        }
    }
}
