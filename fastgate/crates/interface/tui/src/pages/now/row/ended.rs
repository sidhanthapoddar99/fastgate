//! The detail of a run that ended: what broke in it, how its time compares, and the command that
//! does it again. And the row that says why the queue is not known.

use super::wait::NAME;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::runs::{outcome, run_name, run_usual, run_waited, run_worked};
use crate::model::speed::{Change, change};
use crate::pages::opened::fault;
use crate::pages::ran;
use crate::pages::said::Said;
use crate::pages::which::{self, Which};
use crate::pages::{Copied, Detail, Room};
use crate::say::cause;
use crate::widgets::{self, told_in};
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// Says everything about the queue, also why it cannot be read.
pub(in crate::pages::now) const QUEUE: &str = "fastgate queue";

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &CommandRun, room: Room) -> Detail {
    let (sign, word, role) = outcome(&r.result);
    let which = Which {
        project: &r.project,
        worktree: &r.worktree,
        started_ms: Some(r.started_ms),
        by: &r.started_by,
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    let mut said = Said::default();
    said.add(which::first(facts, judged(cx, r, room), room.rows));
    if room.scrolls() {
        said.join(ran::did(cx, r, (room.width, NAME)));
    }
    let left = usize::from(room.rows).saturating_sub(said.lines.len());
    let of = super::history::command(r);
    let last = super::history::lines(cx, &run_name(r), &of, room.width, left);
    said.join(last);
    said.lines.truncate(usize::from(room.rows));
    Detail {
        title: Line::raw("Details"),
        right: Line::from(cx.theme.span(role, format!("{sign} {word}"))),
        lines: said.lines,
        hints: said.hints,
    }
}

/// What broke, how long it took, and the command that does it again. Where they do not all fit,
/// the time gives way first, because the row says it, and then what broke is cut.
fn judged(cx: &Cx<'_>, r: &CommandRun, room: Room) -> Vec<Line<'static>> {
    let mut took = took(cx, r, room.width);
    let again = again(cx, r, room.width);
    let whole = broke(cx, r, room.width, usize::MAX).len();
    if whole + took.len() + again.len() > usize::from(room.rows) {
        took.clear();
    }
    let under = again.len() + took.len();
    let mut lines = broke(
        cx,
        r,
        room.width,
        usize::from(room.rows).saturating_sub(under),
    );
    lines.extend(took);
    lines.extend(again);
    lines
}

/// How much failed, and the first failure with its place.
fn broke(cx: &Cx<'_>, r: &CommandRun, width: u16, most: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = Vec::new();
    if let Some(edited) = r.edited.as_ref().filter(|e| !e.is_empty() && most > 3) {
        lines.extend(told_in(t, ("Changed", edited), (width, NAME), 1));
    }
    let Some(first) = fault::first_failure(r) else {
        return lines;
    };
    if most > 2
        && let Some(what) = fault::broke(r)
    {
        lines.extend(told_in(t, ("What broke", &what), (width, NAME), 1));
    }
    let place = first.location.as_deref().map(cause::place);
    let why = match place {
        Some(place) => format!("{}, at {place}", cause::of(first)),
        None => cause::of(first),
    };
    let left = most.saturating_sub(lines.len()).max(1);
    lines.extend(told_in(t, ("Cause", &why), (width, NAME), left));
    lines
}

/// How long it took, how that compares, and how much of it was the wait, which no usual time has
/// in it, wrapped in the detail's width.
fn took(cx: &Cx<'_>, r: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let usual = run_usual(r, cx.runs()).filter(|_| r.result == fastgate_status::outcome::PASSED);
    let whole = fmt::took(r.whole_ms);
    let usually = usual.map(fmt::took).unwrap_or_default();
    let waited = run_waited(r).filter(|ms| *ms >= 1000);
    let against = match change(run_worked(r), usual) {
        Change::Slower { by, .. } => format!("{} more than the usual {usually}", fmt::took(by)),
        Change::Faster { by, .. } => format!("{} less than the usual {usually}", fmt::took(by)),
        Change::Little { .. } if waited.is_some() => format!("usually {usually}"),
        Change::Little { .. } => format!("and usually {usually}"),
        Change::Same => "as long as usual".into(),
        // Only runs that passed are compared, and only with enough of them.
        Change::Unknown => String::new(),
    };
    let text = match waited {
        Some(waited) => {
            let what = r.wait_kind.as_deref().and_then(crate::say::wait);
            let what = what.map_or(String::new(), |what| format!(" {what}"));
            let rest = match against.is_empty() {
                true => String::new(),
                false => format!(". The rest is {against}"),
            };
            format!(
                "{whole}. It waited {} of that{what}{rest}",
                fmt::took(waited)
            )
        }
        None if !against.is_empty() => format!("{whole}, {against}"),
        // A run that failed still says how long it took.
        None => whole,
    };
    widgets::told(t, "It took", &text, width, NAME)
}

/// A command and the key that copies it. A command too long for its line wraps at its words
/// under its name, so no part of it is cut, and the key stands after its end.
pub(super) fn copied(cx: &Cx<'_>, name: &str, command: String, width: u16) -> Vec<Line<'static>> {
    let compact = cx.width == Width::Compact;
    widgets::commands(cx.theme, (name, NAME), command, width, compact)
}

/// The run again of a run that ended, or why there is none.
fn again(cx: &Cx<'_>, r: &CommandRun, width: u16) -> Vec<Line<'static>> {
    Copied::run(r, None).lines(cx, ("Run it again", NAME), width)
}

/// Why nobody knows what runs, and the command that asks the queue itself.
pub(in crate::pages::now) fn unread(cx: &Cx<'_>, why: &str, room: Room) -> Detail {
    let most = usize::from(room.rows).saturating_sub(1).max(1);
    let mut lines = told_in(cx.theme, ("Why", why), (room.width, NAME), most);
    lines.extend(copied(cx, "Ask it", QUEUE.into(), room.width));
    lines.truncate(usize::from(room.rows));
    Detail::new(cx, "The queue could not be read", String::new(), lines)
}
