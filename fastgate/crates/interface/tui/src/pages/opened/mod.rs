//! The opened run: what failed and where, where the time went, and the log at the right place.

mod cause;
mod chosen;
pub(crate) mod facts;
pub(crate) mod fault;
mod graphbox;
mod log;
mod runbox;
mod table;
mod timebox;
pub(crate) mod timeline;
mod top;
pub(crate) mod words;

use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::model::runs::silent;
use crate::pages::{Detail, Room, Tile};
use crate::theme::Role;
use crate::widgets::{APART, details};
use ratatui::text::{Line, Span};
pub(crate) use runbox::{Click, RunBox, head};
pub(crate) use timebox::scrolled;

/// The scale, the whole run and one target: the time line says nothing with fewer.
pub(crate) const TIMELINE: usize = 3;
/// At most this many rows say what else failed.
const CAUSES: usize = 4;
/// What heads the words of a run that was stopped before anything failed.
pub(crate) const HOW_FAR: &str = "How far it got";
/// The cells of a box's edge that no title and no note may take.
const EDGE_ENDS: usize = 4;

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

/// What failed and where with the other causes, and the command that repeats the one in view, each
/// in a box of its own. A run with nothing to say of a failure has only the command's.
pub(crate) fn boxes(cx: &Cx<'_>, opened: &Opened, width: u16) -> (Option<Detail>, Detail) {
    let again = chosen::again(cx, opened, width);
    match failures(cx, opened, width) {
        Some(failures) => (Some(with_id(cx, opened, failures, width)), again),
        None => (None, with_id(cx, opened, again, width)),
    }
}

fn failures(cx: &Cx<'_>, opened: &Opened, width: u16) -> Option<Detail> {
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
    let (title, role) = match &opened.what {
        What::Run(run) if fault::broke(run).is_none() => match silent(run) {
            Some(_) => (HOW_FAR, Role::Warn),
            // All it has to say is that the code changed since.
            None => ("For older code", Role::Warn),
        },
        _ => ("Failures", Role::Bad),
    };
    (!lines.is_empty()).then(|| Detail {
        title: Line::from(cx.theme.span(role, title)),
        right: note,
        lines,
        ..Detail::default()
    })
}

/// The run's ID with its copy button on the box's edge, where it costs the page no row, and the
/// version of fastgate it ran with. What stands there already gives way where it does not fit
/// beside the ID, and the version gives way before that.
fn with_id(cx: &Cx<'_>, opened: &Opened, mut boxed: Detail, width: u16) -> Detail {
    let Some(id) = opened.run_id() else {
        return boxed;
    };
    let mut right = Line::from(cx.theme.span(Role::Dim, "Run ID "));
    right.spans.extend(details::run_id(cx.theme, id));
    let version = opened.fastgate().map(|v| format!("fastgate {v}"));
    let version = version.map(|v| Line::from(cx.theme.span(Role::Dim, v)));
    let edge = std::mem::take(&mut boxed.right);
    for more in [edge, version.unwrap_or_default()] {
        let both = boxed.title.width() + right.width() + more.width() + 2 * APART + EDGE_ENDS;
        if more.width() > 0 && both < usize::from(width) {
            right.push_span(Span::raw(" ".repeat(APART)));
            right.spans.extend(more.spans);
        }
    }
    boxed.right = right;
    boxed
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
        ..Detail::default()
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
