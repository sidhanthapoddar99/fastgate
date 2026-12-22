//! The opened run: what failed and where, where the time went, and the log at the right place.

mod cause;
mod chosen;
pub(crate) mod facts;
pub(crate) mod fault;
mod log;
mod table;
mod timebox;
pub(crate) mod timeline;
mod top;
pub(crate) mod words;

use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::pages::{Detail, Room, Tile};
use crate::theme::Role;
use ratatui::text::Line;
pub(crate) use timebox::TimeBox;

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
