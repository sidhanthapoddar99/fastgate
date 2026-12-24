//! The details of a run that ended, the same on every page: the rows that name it, the command
//! that does it again, what it used, why it did not pass, and last its time line. An empty line
//! stands before each part. In a box that does not scroll, the reason and then the command keep
//! their rows.

use super::broke::Broke;
use super::{time_line, used};
use crate::cx::Cx;
use crate::pages::said::Said;
use crate::pages::which::{Facts, first};
use crate::pages::{Copied, Detail, Room};
use crate::widgets::details::SHORT;
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// What a page says of the run in its own words.
pub(crate) struct Rows {
    /// Which run it is.
    pub(crate) facts: Facts,
    /// Its time, and what else comes first where not all fit.
    pub(crate) first: Vec<Line<'static>>,
    /// The rows that give way before those.
    pub(crate) then: Vec<Line<'static>>,
    /// What the page has to say after what the run used, where the box scrolls.
    pub(crate) after: Said,
}

pub(crate) fn ended(
    cx: &Cx<'_>,
    run: &CommandRun,
    rows: Rows,
    (room, names): (Room, u16),
) -> Detail {
    let again = Copied::run(run, None).block_in(cx, "Run it again", room);
    let broke = Broke::of(run);
    let said = match room.scrolls() {
        true => {
            let mut said = Said::default();
            said.add(first(rows.facts, rows.first, room.rows));
            said.add(rows.then);
            said.add(apart(again));
            said.join(used(cx, run, (room.width, names)));
            said.join(rows.after);
            let broke = broke.map(|broke| broke.lines(cx.theme, room.width, usize::MAX));
            said.add(broke.into_iter().flat_map(apart));
            said.join(time_line(cx, run, room.width));
            said
        }
        false => {
            let mut said = Said::default();
            let lines = |rows| broke.map(|broke| broke.lines(cx.theme, room.width, rows));
            said.add(short(
                rows,
                again,
                |left| lines(left).unwrap_or_default(),
                room,
            ));
            said
        }
    };
    // How it ended stands in the part that says why, so the box's edge has nothing to say.
    Detail::said(Line::default(), said)
}

/// The lines of a part under an empty one.
fn apart(lines: Vec<Line<'static>>) -> impl Iterator<Item = Line<'static>> {
    std::iter::once(Line::default()).chain(lines)
}

/// In the few rows of a box that does not scroll: the run's ID, why it did not pass, the command
/// where it fits whole, and as many of the other rows as are left.
fn short(
    rows: Rows,
    again: Vec<Line<'static>>,
    broke: impl FnOnce(usize) -> Vec<Line<'static>>,
    room: Room,
) -> Vec<Line<'static>> {
    let id = usize::from(rows.facts.run_id.is_some());
    let mut left = usize::from(room.rows).saturating_sub(id);
    let broke = broke(left);
    left = left.saturating_sub(broke.len());
    let again = if again.len() <= left {
        again
    } else {
        Vec::new()
    };
    left -= again.len();
    let parts: Vec<_> = [again, broke]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let spaced = room.rows >= SHORT && left >= parts.len();
    if spaced {
        left -= parts.len();
    }
    let fit = u16::try_from(id + left).unwrap_or(room.rows);
    let mut lines = first(rows.facts, rows.first, fit);
    lines.extend(rows.then);
    lines.truncate(id + left);
    for part in parts {
        if spaced {
            lines.push(Line::default());
        }
        lines.extend(part);
    }
    lines
}
