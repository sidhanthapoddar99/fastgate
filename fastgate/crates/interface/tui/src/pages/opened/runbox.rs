//! The picture of an opened run in its box: the time line with its table, or the graph. Drawing
//! it, the mouse over it and the wheel all ask this one place, so they agree on what stands where.

use super::graphbox::GraphBox;
use super::timebox::TimeBox;
use crate::app::opened::{Opened, Over, Spot, What};
use crate::cx::Cx;
use crate::model::shape::Shows;
use crate::pages::ran::shape::{NO_RECORD, NO_RECORD_SHORT, TIME_LINE, title};
use crate::pages::said::Tip;
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;
use std::ops::Range;

enum Shape<'a> {
    Time(TimeBox<'a>),
    Graph(GraphBox<'a>),
}

pub(crate) struct RunBox<'a> {
    shape: Shape<'a>,
    /// Why the graph is not there, over the time line that stands in for it.
    why: Vec<Line<'static>>,
}

/// What a click in the box does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Click {
    /// Chooses this target of the run.
    Target(usize),
    /// Shows each node of this fold.
    Unfold(String),
}

fn wants_graph(cx: &Cx<'_>) -> bool {
    cx.scope.shape.shows == Shows::Graph
}

/// The lines that say why a run has no graph. None where the time line is asked for.
fn why(cx: &Cx<'_>, opened: &Opened, width: u16) -> Vec<Line<'static>> {
    let What::Run(run) = &opened.what else {
        return Vec::new();
    };
    match wants_graph(cx) && run.graph.is_none() {
        true => wrapped(cx.theme, Role::Dim, NO_RECORD, width),
        false => Vec::new(),
    }
}

/// What the box names itself: both pictures, the open one marked, and the cells of each.
pub(crate) fn head(cx: &Cx<'_>) -> (Line<'static>, Vec<(Range<u16>, Shows)>) {
    let (spans, shapes) = title(cx, TIME_LINE);
    let places = shapes.into_iter().map(|shape| (shape.cells, shape.shows));
    (Line::from(spans), places.collect())
}

impl<'a> RunBox<'a> {
    /// What stands in `lines` lines of `width` cells. `None` for a cause whose run is gone.
    pub(crate) fn of(
        cx: &Cx<'_>,
        opened: &'a Opened,
        (width, lines): (u16, usize),
    ) -> Option<Self> {
        if wants_graph(cx)
            && let Some(graph) = GraphBox::of(cx, opened, (width, lines))
        {
            return Some(Self {
                shape: Shape::Graph(graph),
                why: Vec::new(),
            });
        }
        let mut why = why(cx, opened, width);
        // The time line keeps its least lines first.
        let free = lines.saturating_sub(super::TIMELINE);
        if why.len() > free {
            why = wrapped(cx.theme, Role::Dim, NO_RECORD_SHORT, width);
            why.truncate(free);
        }
        Some(Self {
            shape: Shape::Time(TimeBox::of(opened, lines - why.len())?),
            why,
        })
    }

    /// The lines it takes when there is room for all of them.
    pub(crate) fn wanted(cx: &Cx<'_>, opened: &Opened, width: u16) -> usize {
        let graph = wants_graph(cx).then(|| GraphBox::wanted(cx, opened, width));
        graph
            .flatten()
            .unwrap_or_else(|| TimeBox::wanted(opened) + why(cx, opened, width).len())
    }

    /// The lines it fills, which can be fewer than it was given.
    pub(crate) fn height(&self) -> usize {
        match &self.shape {
            Shape::Time(time) => self.why.len() + time.height(),
            Shape::Graph(graph) => graph.height(),
        }
    }

    pub(crate) fn lines(&self, cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
        match &self.shape {
            Shape::Time(time) => {
                let why = self.why.iter().cloned();
                why.chain(time.lines(cx, width)).collect()
            }
            Shape::Graph(graph) => graph.lines(),
        }
    }

    /// What of the graph is out of view, in a few words. The table under the time line says it
    /// in a line of its own.
    pub(crate) fn note(&self) -> String {
        let (above, below) = match &self.shape {
            Shape::Graph(graph) => graph.hidden(),
            Shape::Time(_) => (0, 0),
        };
        let parts = [(above, "↑", "above"), (below, "↓", "below")].into_iter();
        let parts = parts.filter(|(n, ..)| *n > 0);
        let mut parts: Vec<String> = parts
            .map(|(n, sign, word)| format!("{sign} {n} {word}"))
            .collect();
        if !parts.is_empty() {
            parts.push("the wheel".into());
        }
        parts.join(", ")
    }

    /// The line of the time line that is drawn on this line of the box.
    fn in_time(&self, line: usize) -> Option<(&TimeBox<'a>, usize)> {
        match &self.shape {
            Shape::Time(time) => Some((time, line.checked_sub(self.why.len())?)),
            Shape::Graph(_) => None,
        }
    }

    /// What stands under the mouse, and what a click there does.
    pub(crate) fn over(&self, line: usize, cell: u16) -> Option<(Over, Option<Click>)> {
        if let Shape::Graph(graph) = &self.shape {
            return graph.over(line, cell);
        }
        let (time, line) = self.in_time(line)?;
        let spot = time.spot(line)?;
        let click = match spot {
            Spot::Target(target) => Some(Click::Target(target)),
            Spot::Whole => None,
        };
        Some((Over::Spot(spot), click))
    }

    /// The cells that stand out: those of what is under the mouse, else of the chosen target.
    pub(crate) fn marked(&self, width: u16) -> Vec<(usize, Range<u16>)> {
        match &self.shape {
            Shape::Time(time) => {
                let lines = time.marked().into_iter();
                lines
                    .map(|line| (self.why.len() + line, 0..width))
                    .collect()
            }
            Shape::Graph(graph) => graph.marked().into_iter().collect(),
        }
    }

    /// All that is known of what stands under the mouse.
    pub(crate) fn tip(&self, cx: &Cx<'_>, line: usize, cell: u16) -> Option<Tip> {
        match &self.shape {
            Shape::Time(_) => {
                let (time, line) = self.in_time(line)?;
                time.tip(cx, line)
            }
            Shape::Graph(graph) => graph.tip(cx, line, cell),
        }
    }

    /// The first row in view of what scrolls: the table under the time line, or the graph.
    pub(crate) fn top(&self) -> Option<usize> {
        match &self.shape {
            Shape::Time(time) => time.top(),
            Shape::Graph(graph) => Some(graph.top()),
        }
    }

    /// The same once this is in view, when it is not now.
    pub(crate) fn reaching(&self, over: Over) -> Option<usize> {
        match (&self.shape, over) {
            (Shape::Time(time), Over::Spot(spot)) => time.reaching(spot),
            // The mouse is over what is in view.
            _ => None,
        }
    }

    /// The same after a turn of the wheel on this line. `None` where nothing scrolls.
    pub(crate) fn turned(&self, line: usize, by: i8) -> Option<usize> {
        match &self.shape {
            Shape::Time(_) => {
                let (time, line) = self.in_time(line)?;
                time.turned(line, by)
            }
            Shape::Graph(graph) => graph.turned(by),
        }
    }
}
