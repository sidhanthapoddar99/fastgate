//! The graph of an opened run in its box. The chosen target never hides in a fold, and a box with
//! fewer rows than the picture shows the part that the chosen target stands in.

use super::runbox::Click;
use crate::app::opened::{OpenTarget, Opened, Over, What};
use crate::cx::Cx;
use crate::model::graph::{Graph, Source, of_run};
use crate::pages::graph::{Asked, On, Picture, ROWS, Subject, tip};
use crate::pages::said::Tip;
use fastgate_status::CommandRun;
use ratatui::text::Line;
use std::ops::Range;

pub(super) struct GraphBox<'a> {
    run: &'a CommandRun,
    targets: Vec<OpenTarget<'a>>,
    graph: Graph,
    picture: Picture,
    /// The first line in view, and how many are.
    top: usize,
    rows: usize,
    /// The place under the mouse, else that of the chosen target.
    shown: Option<usize>,
}

impl<'a> GraphBox<'a> {
    /// `None` for a cause whose run is gone, and for a run that did not record what its targets
    /// needed.
    pub(super) fn of(cx: &Cx<'_>, opened: &'a Opened, (width, rows): (u16, usize)) -> Option<Self> {
        let What::Run(run) = &opened.what else {
            return None;
        };
        let targets = opened.targets();
        let graph = of_run(run, &targets)?;
        let chosen = graph.node_of(Source::Target(opened.target));
        let asked = Asked {
            width,
            rows,
            chosen,
            run: &run.id,
        };
        let picture = Picture::of(cx, &graph, &asked);
        let chosen = chosen.and_then(|node| picture.place_of(node));
        let shown = match opened.hovered {
            Some(Over::Place(place)) => Some(place).filter(|at| *at < picture.places.len()),
            _ => chosen,
        };
        let last = picture.lines.len().saturating_sub(rows);
        let top = opened.table_top.unwrap_or_else(|| {
            let line = chosen.map_or(0, |at| picture.places[at].0);
            // The names of the columns stay in view as long as the chosen one does.
            if line < rows { 0 } else { line + 1 - rows }
        });
        Some(Self {
            run,
            targets,
            graph,
            top: top.min(last),
            rows: rows.min(picture.lines.len()),
            picture,
            shown,
        })
    }

    /// `None` as in [`Self::of`].
    pub(super) fn wanted(cx: &Cx<'_>, opened: &Opened, width: u16) -> Option<usize> {
        Some(GraphBox::of(cx, opened, (width, ROWS))?.picture.lines.len())
    }

    pub(super) fn height(&self) -> usize {
        self.rows
    }

    pub(super) fn lines(&self) -> Vec<Line<'static>> {
        let lines = self.picture.lines.iter().skip(self.top);
        lines.take(self.rows).cloned().collect()
    }

    fn at(&self, line: usize, cell: u16) -> Option<(usize, &On)> {
        let line = line + self.top;
        let mut places = self.picture.places.iter().enumerate();
        let here = |(_, (of, cells, _)): &(usize, &(usize, Range<u16>, On))| {
            *of == line && cells.contains(&cell)
        };
        places.find(here).map(|(place, (.., on))| (place, on))
    }

    pub(super) fn over(&self, line: usize, cell: u16) -> Option<(Over, Option<Click>)> {
        let (place, on) = self.at(line, cell)?;
        let click = match on {
            On::Fold { key, .. } => Some(Click::Unfold(key.clone())),
            On::Node(node) => match self.graph.nodes[*node].source {
                Source::Target(target) => Some(Click::Target(target)),
                _ => None,
            },
        };
        Some((Over::Place(place), click))
    }

    pub(super) fn marked(&self) -> Option<(usize, Range<u16>)> {
        let (line, cells, _) = &self.picture.places[self.shown?];
        let line = line
            .checked_sub(self.top)
            .filter(|line| *line < self.rows)?;
        Some((line, cells.clone()))
    }

    pub(super) fn tip(&self, cx: &Cx<'_>, line: usize, cell: u16) -> Option<Tip> {
        let (_, on) = self.at(line, cell)?;
        let of = Subject::Ended(self.run, &self.targets);
        Some(tip(cx, (&self.graph, &of), on))
    }

    /// How many lines stand over those in view, and how many under them.
    pub(super) fn hidden(&self) -> (usize, usize) {
        (self.top, self.picture.lines.len() - self.rows - self.top)
    }

    pub(super) fn top(&self) -> usize {
        self.top
    }

    pub(super) fn turned(&self, by: i8) -> Option<usize> {
        let last = self.picture.lines.len() - self.rows;
        (last > 0).then(|| self.top.saturating_add_signed(by.into()).min(last))
    }
}
