//! What the list cannot say of the selected run: how its time compares with the usual one, the
//! command that does it again, what it did, and why it failed.

use super::row::Row;
use super::row::Set;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::ran;
use crate::pages::said::Said;
use crate::pages::which::{self, Which};
use crate::pages::{Detail, Room};
use crate::say;
use crate::widgets::details::timed;
use crate::widgets::under;
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// The column of the names in front of the facts.
pub(super) const NAME: u16 = 13;

/// `old`: as in [`super::row::set`], so the detail says what the list beside it leaves out.
pub(super) fn detail(
    cx: &Cx<'_>,
    row: &Row,
    run: &CommandRun,
    (old, room): (bool, Room),
) -> Detail {
    let set = super::row::set(cx, old);
    let which = Which {
        run_id: run.short_id.as_deref(),
        project: &run.project,
        worktree: &run.worktree,
        started_ms: Some(run.started_ms),
        by: &run.started_by,
        fastgate: Some(&run.fastgate),
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    // The bar and what the run wrote stand below in full where the box scrolls. A run that was
    // stopped kept none of its parts, so it has only the short form.
    let others = match (room.scrolls(), silent(run)) {
        (true, None) => Vec::new(),
        _ => super::row::told(cx, row, run, (set, room.width)),
    };
    let few = matches!(set, Set::Wide | Set::Full);
    let reused = ran::reuse(cx, run, (room.width, NAME)).filter(|_| room.scrolls() || !few);
    let facts = facts
        .time(took(cx, row, run, room.width))
        .others(others)
        .reused(reused);
    let facts = match room.scrolls() {
        true => facts,
        false => facts.signs(signs(cx, run, set, room.width)),
    };
    ran::ended(cx, run, (facts, Said::default()), (room, NAME))
}

/// The signs of the list's bars, last of the rows, so they give way first.
fn signs(cx: &Cx<'_>, run: &CommandRun, set: Set, width: u16) -> Vec<Line<'static>> {
    if matches!(set, Set::Few | Set::Bare) || run.parts.read().is_none() {
        return Vec::new();
    }
    let legend = super::row::legend(cx, width.saturating_sub(NAME));
    under(cx.theme, ("Bars", NAME), legend)
}

/// How long it took, failed or not, held against its usual time in the colour of its pace.
fn took(cx: &Cx<'_>, row: &Row, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let took = fmt::took(run.whole_ms);
    // A stopped run with no usual time has nothing to be held against, and says nothing of it.
    let against =
        match run.result == fastgate_status::outcome::INTERRUPTED && row.usual_ms.is_none() {
            true => None,
            false => Some(say::usual::paced(run, row.usual_ms)),
        };
    let lines = timed(t, &took, against, width - NAME);
    under(t, ("Time", NAME), lines)
}
