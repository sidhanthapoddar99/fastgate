//! The opened run: what failed and where, where the time went, and the log at the right place.

mod cause;
mod chosen;
pub(crate) mod facts;
pub(crate) mod fault;
mod log;
pub(crate) mod timeline;
mod top;
pub(crate) mod words;

use crate::app::log::LogState;
use crate::app::opened::{Opened, Pane, What};
use crate::cx::Cx;
use crate::pages::Room;
use crate::theme::Role;
use crate::widgets::ends;
use ratatui::text::{Line, Span};

/// Below this many rows no blank row is kept.
const AIRY: u16 = 28;
/// The log keeps at least this many rows, or a quarter of a tall window. What it shows above a
/// failure is a third of them, so the failure and its values are in sight.
const LOG: u16 = 6;
/// A head and two rows: the time line says nothing with fewer.
const TIMELINE: usize = 3;
/// At most this many rows say what else failed.
const CAUSES: usize = 4;

/// Everything between the page bar and the notice.
pub(crate) fn lines(cx: &Cx<'_>, opened: &Opened, room: Room) -> Vec<Line<'static>> {
    let mut lines = above(cx, opened, room);
    let log = log::view(cx, opened, log_room(&lines, room));
    let (mut head, place) = log::head(cx, opened, log.shown);
    match opened.pane {
        Pane::Whole => head.spans.insert(0, Span::raw("  ")),
        Pane::LogOnly => {
            let name = format!(" · {}", top::name(cx, &opened.what));
            head.push_span(cx.theme.span(Role::Dim, name));
        }
    }
    lines.push(ends(head, place, room.width));
    lines.extend(log.lines);
    lines
}

/// How many lines of the log [`lines`] shows in this room.
pub(crate) fn log_rows(cx: &Cx<'_>, opened: &Opened, room: Room) -> usize {
    let above = above(cx, opened, room);
    log::view(cx, opened, log_room(&above, room)).shown
}

/// The first line of the log when its end is in view.
pub(crate) fn last_top(cx: &Cx<'_>, opened: &Opened, room: Room) -> usize {
    let left = log_room(&above(cx, opened, room), room);
    opened.log.read().map_or(0, |log| log::last_top(log, left))
}

/// What the lines above the log and the log's own head leave.
fn log_room(above: &[Line<'static>], room: Room) -> Room {
    let taken = u16::try_from(above.len()).unwrap_or(room.rows);
    Room {
        rows: room.rows.saturating_sub(taken + 1),
        ..room
    }
}

/// The lines above the log, what a person needs first at the top. In a low window the last ones
/// are cut.
fn above(cx: &Cx<'_>, opened: &Opened, room: Room) -> Vec<Line<'static>> {
    if opened.pane == Pane::LogOnly {
        return Vec::new();
    }
    let log = match &opened.log {
        // One sentence says why there is none.
        LogState::Missing(_) => 2,
        _ => LOG.max(room.rows / 4),
    };
    let most = usize::from(room.rows.saturating_sub(log + 1));
    let (mut lines, mut under) = (first(cx, opened, room.width), under(cx, opened, room.width));
    if room.rows < AIRY {
        lines.retain(|line| line.width() > 0);
        under.retain(|line| line.width() > 0);
    }
    if let What::Run(run) = &opened.what {
        let left = most.saturating_sub(lines.len() + under.len());
        let rows = left.max(TIMELINE);
        lines.extend(timeline::lines(cx, opened, run, room.width, rows));
    }
    lines.extend(under);
    lines.truncate(most);
    lines
}

/// Which run it is, why it failed, and its key numbers.
fn first(cx: &Cx<'_>, opened: &Opened, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![top::title(cx, opened, width), Line::default()];
    match &opened.what {
        What::Run(run) => {
            lines.extend(top::failed(cx, run, width));
            lines.extend(top::edited(cx, run, width));
            if lines.len() > 2 {
                lines.push(Line::default());
            }
            lines.extend(facts::lines(cx, run, width));
            lines.push(Line::default());
        }
        What::Cause(found) => lines.extend(cause::lines(cx, opened, found, width)),
    }
    lines
}

/// Between the time line and the log: the selected target, its command and its failures.
fn under(cx: &Cx<'_>, opened: &Opened, width: u16) -> Vec<Line<'static>> {
    let mut under = vec![Line::default()];
    if let What::Run(run) = &opened.what {
        under.extend(chosen::line(cx, opened, run, width));
    }
    under.push(chosen::again(cx, opened, width));
    under.extend(chosen::causes(cx, opened, width, CAUSES));
    under.push(Line::default());
    under
}

#[cfg(test)]
pub(crate) mod tests;
