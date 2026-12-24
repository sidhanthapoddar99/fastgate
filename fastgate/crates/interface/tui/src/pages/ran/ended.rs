//! The details of a run that ended, the same on every page: the facts that name it, the command
//! that does it again, what it used, why it did not pass, and last its time line. An empty line
//! stands before each part. In a box that does not scroll, the reason and then the command keep
//! their rows.

use super::broke::Broke;
use super::{time_line, used};
use crate::cx::Cx;
use crate::pages::said::Said;
use crate::pages::which::Facts;
use crate::pages::{Copied, Detail, Room};
use crate::widgets::details::SHORT;
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// `after`: what the page has to say after what the run used, where the box scrolls.
pub(crate) fn ended(
    cx: &Cx<'_>,
    run: &CommandRun,
    (facts, after): (Facts, Said),
    (room, names): (Room, u16),
) -> Detail {
    let again = Copied::run(run, None).block_in(cx, "Run it again", room);
    let place = (room.width, names);
    let broke = Broke::of(cx.theme, run, place);
    let mut said = Said::default();
    if room.scrolls() {
        said.add(facts.rows(room.rows.into()));
        said.add([Line::default()]);
        said.add(again);
        said.join(used(cx, run, place));
        said.join(after);
        if let Some(broke) = broke {
            said.add([Line::default()]);
            said.join(broke.told(cx.theme, place));
        }
        said.join(time_line(cx, run, room.width));
    } else {
        said.add(short(cx, facts, (again, broke), (room, names)));
    }
    // How it ended stands in the part that says why, so the box's edge has nothing to say.
    Detail::said(Line::default(), said)
}

/// In the few rows of a box that does not scroll: the run's ID, how it ended, the command where
/// it fits whole beside that, more of why it did not pass, and as many of the other facts as are
/// left.
fn short(
    cx: &Cx<'_>,
    facts: Facts,
    (again, broke): (Vec<Line<'static>>, Option<Broke>),
    (room, names): (Room, u16),
) -> Vec<Line<'static>> {
    let id = facts.id_rows();
    let mut left = usize::from(room.rows).saturating_sub(id);
    let least = broke.as_ref().map_or(0, Broke::least);
    let again = if least + again.len() <= left {
        again
    } else {
        Vec::new()
    };
    left -= again.len();
    let place = (room.width, names);
    let broke = broke.map(|broke| broke.short(cx.theme, place, left));
    let broke = broke.unwrap_or_default();
    left -= broke.len();
    let parts: Vec<_> = [again, broke]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let spaced = room.rows >= SHORT && left >= parts.len();
    if spaced {
        left -= parts.len();
    }
    let mut lines = facts.rows(id + left);
    for part in parts {
        if spaced {
            lines.push(Line::default());
        }
        lines.extend(part);
    }
    lines
}
