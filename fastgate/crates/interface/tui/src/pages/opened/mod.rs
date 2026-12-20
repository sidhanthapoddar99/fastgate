//! The opened run: what failed and where, where the time went, and the log at the right place.

mod cause;
mod chosen;
pub(crate) mod facts;
pub(crate) mod fault;
mod log;
pub(crate) mod timeline;
mod top;
pub(crate) mod words;

use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::pages::{Detail, Room, Tile};
use crate::theme::Role;
use ratatui::text::Line;

/// A head and two rows: the time line says nothing with fewer.
pub(crate) const TIMELINE: usize = 3;
/// At most this many rows say what else failed.
const CAUSES: usize = 4;

/// `Runs › harbor gate in slot-3, Fri 16:48`, and how it ended at the right edge.
pub(crate) fn title(cx: &Cx<'_>, opened: &Opened, width: u16) -> Line<'static> {
    top::title(cx, opened, width)
}

/// The run's key numbers. A cause whose run is gone has none.
pub(crate) fn tiles(cx: &Cx<'_>, opened: &Opened) -> Vec<Tile> {
    match &opened.what {
        What::Run(run) => facts::tiles(cx, run),
        What::Cause(_) => Vec::new(),
    }
}

/// What failed and where, the other causes, and the command that repeats the one in view. For a
/// run that passed, only that command.
/// `short`: the page has no room to spare, so the command stands on one line where it fits.
pub(crate) fn fault(cx: &Cx<'_>, opened: &Opened, (width, short): (u16, bool)) -> Detail {
    let t = cx.theme;
    let mut lines = match &opened.what {
        What::Run(run) => {
            let mut lines = top::failed(cx, run, width);
            lines.extend(top::edited(cx, run, width).into_iter().flatten());
            lines
        }
        What::Cause(found) => cause::lines(cx, opened, found, width),
    };
    let (note, causes) = chosen::causes(cx, opened, width, CAUSES);
    if !causes.is_empty() && !lines.is_empty() {
        lines.push(Line::default());
    }
    lines.extend(causes);
    let again = chosen::again(cx, opened, width, short);
    let failed = !lines.is_empty();
    lines.extend(again);
    let title = match failed {
        true => Line::from(t.span(Role::Bad, "Failures")),
        false => Line::raw("Again"),
    };
    Detail {
        title,
        right: note,
        lines,
        hints: Vec::new(),
    }
}

/// The time line in at most `rows` rows, with the facts of the selected target under it, apart
/// from the chart under a rule with its name. Empty for a cause whose run is gone.
pub(crate) fn timeline(
    cx: &Cx<'_>,
    opened: &Opened,
    width: u16,
    rows: usize,
) -> Vec<Line<'static>> {
    let What::Run(run) = &opened.what else {
        return Vec::new();
    };
    let chosen = chosen(cx, opened, width, rows);
    let mut lines = timeline::lines(cx, opened, run, width, chart_rows(rows, &chosen));
    lines.extend(chosen);
    lines
}

/// The facts of the target the time line marks, under a rule with its name, only where the time
/// line keeps its least rows beside them. With one row to spare they stand alone and name it.
fn chosen(cx: &Cx<'_>, opened: &Opened, width: u16, rows: usize) -> Vec<Line<'static>> {
    let What::Run(run) = &opened.what else {
        return Vec::new();
    };
    let fits = |lines: Vec<Line<'static>>| (rows >= TIMELINE + lines.len()).then_some(lines);
    let ruled = fits(chosen::lines(cx, opened, run, (width, true)));
    let alone = || fits(chosen::lines(cx, opened, run, (width, false)));
    ruled.or_else(alone).unwrap_or_default()
}

/// The rows the chart has beside these facts.
fn chart_rows(rows: usize, chosen: &[Line<'static>]) -> usize {
    rows.saturating_sub(chosen.len()).max(TIMELINE)
}

/// The target whose row stands at `line` of the time line in `rows` rows of `width` cells.
pub(crate) fn timeline_target(
    cx: &Cx<'_>,
    opened: &Opened,
    (width, rows): (u16, usize),
    line: usize,
) -> Option<usize> {
    let What::Run(run) = &opened.what else {
        return None;
    };
    let chosen = chosen(cx, opened, width, rows);
    timeline::target_at(opened, run, chart_rows(rows, &chosen), line)
}

/// How many rows the whole time line would take, the target's facts included.
pub(crate) fn timeline_rows(cx: &Cx<'_>, opened: &Opened) -> usize {
    match &opened.what {
        What::Run(run) => {
            let facts = chosen::lines(cx, opened, run, (200, true)).len();
            timeline::lines(cx, opened, run, 200, 64).len() + facts
        }
        What::Cause(_) => 0,
    }
}

/// The log in `room`: whose it is and which failure is in view, which of its lines show, and
/// the lines.
pub(crate) fn log(cx: &Cx<'_>, opened: &Opened, room: Room) -> Detail {
    let view = log::view(cx, opened, room);
    let (mut title, place) = log::head(cx, opened, view.shown);
    if opened.pane == crate::app::opened::Pane::LogOnly {
        let name = format!(" · {}", top::name(cx, &opened.what));
        title.push_span(cx.theme.span(Role::Dim, name));
    }
    Detail {
        title,
        right: place,
        lines: view.lines,
        hints: Vec::new(),
    }
}

/// How many lines of the log show in this room.
pub(crate) fn log_rows(cx: &Cx<'_>, opened: &Opened, room: Room) -> usize {
    log::view(cx, opened, room).shown
}

/// The first line of the log when its end is in view.
pub(crate) fn last_top(opened: &Opened, room: Room) -> usize {
    opened.log.read().map_or(0, |log| log::last_top(log, room))
}

#[cfg(test)]
pub(crate) mod tests;
