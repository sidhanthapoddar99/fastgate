//! The box over the runs that ended: what runs and waits now, as Recent and Now have it, under the
//! columns of this page.

use super::{LIVE, row, window};
use crate::cx::{Cx, Gap};
use crate::pages::now::Now;
use crate::pages::recent::{cells, live_box};
use crate::pages::{Drawn, Enter, Item, PageModel, Section, Val};
use ratatui::text::Line;

/// What runs and waits of the projects the page shows. Its rows are the page's first items, so a
/// place among them is one among the items.
#[derive(Default)]
pub(super) struct Live {
    now: Option<Now>,
    pub(super) rows: usize,
}

impl Live {
    /// Its items, sorted by the same values as the runs that ended.
    pub(super) fn of(cx: &Cx<'_>) -> (Self, Vec<Item>) {
        let window = window::current(cx);
        // The two lists come at once, so the selection does not start on a row of this one and
        // then go to the runs that ended.
        let reading = match cx.commands() {
            Ok(_) => window.is_none() && !cx.runs_listed_here(),
            Err(gap) => gap == Gap::Reading,
        };
        if reading {
            return Default::default();
        }
        let now = Now::live(cx, window.map_or_else(|| cx.runs(), |w| w.runs.as_slice()));
        let mut items = now.items(cx, |_| LIVE);
        for (item, live) in items.iter_mut().zip(now.rows(cx)) {
            let times = cells::times(cx, live);
            item.vals = times.map_or_else(|| vec![Val::Missing; 3], |times| row::vals(times, None));
        }
        let (now, rows) = (Some(now), items.len());
        (Self { now, rows }, items)
    }

    /// The list that says everything of this item. `None` for a run that ended.
    pub(super) fn at(&self, at: usize) -> Option<&Now> {
        self.now.as_ref().filter(|_| at < self.rows)
    }

    pub(super) fn cells(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let live = self.at(at).and_then(|now| now.at(cx, at));
        live.map_or_else(Vec::new, |live| cells::cells(cx, live, drawn))
    }

    /// To the earlier runs of its target, unless those are the list already.
    pub(super) fn enter(&self, cx: &Cx<'_>, at: usize) -> Enter {
        let enter = self.at(at).map(|now| now.enter(cx, Some(at)));
        let there = match &enter {
            Some(Enter::Go { project, find, .. }) => window::lists(cx, project.as_deref(), find),
            Some(Enter::Runs { project, .. }) => window::lists(cx, Some(project), ""),
            _ => false,
        };
        enter.filter(|_| !there).unwrap_or(Enter::Nothing)
    }
}

/// Its box. `old`: some of the runs that ended are older than a week, which widens a column.
pub(super) fn section(cx: &Cx<'_>, old: bool, head: bool) -> Section {
    Section {
        head,
        ..live_box(row::live_columns(cx, old))
    }
}
