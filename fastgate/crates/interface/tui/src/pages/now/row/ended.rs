//! The detail of a run that ended: how its time compares, the command that does it again, what it
//! did and why it failed. And the row that says why the queue is not known.

use super::wait::NAME;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{run_name, run_usual, run_waited, run_worked};
use crate::model::speed::{Change, change};
use crate::pages::ran::{self, Rows};
use crate::pages::said::Said;
use crate::pages::which::{self, Which};
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::details::{self, Pace, Shown, flowed};
use crate::widgets::{self, told_in};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// Says everything about the queue, also why it cannot be read.
pub(in crate::pages::now) const QUEUE: &str = "fastgate queue";

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &CommandRun, room: Room) -> Detail {
    let which = Which {
        run_id: r.short_id.as_deref(),
        project: &r.project,
        worktree: &r.worktree,
        started_ms: Some(r.started_ms),
        by: &r.started_by,
        fastgate: Some(&r.fastgate),
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    let mut first = Vec::new();
    if let Some(edited) = r.edited.as_ref().filter(|e| !e.is_empty()) {
        let most = if room.scrolls() { usize::MAX } else { 1 };
        first.extend(told_in(
            cx.theme,
            ("Changed", edited),
            (room.width, NAME),
            most,
        ));
    }
    first.extend(took(cx, r, room.width));
    let after = match room.scrolls() {
        true => {
            let of = super::history::command(r);
            let rows = usize::from(room.rows);
            super::history::lines(cx, &run_name(r), &of, room.width, rows)
        }
        false => Said::default(),
    };
    let rows = Rows {
        facts,
        first,
        then: Vec::new(),
        after,
    };
    ran::ended(cx, r, rows, (room, NAME))
}

/// How long it took, how much of it was the wait, which no usual time has in it, and how the rest
/// compares in the colour of its pace, wrapped in the detail's width.
fn took(cx: &Cx<'_>, r: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let usual = run_usual(r, cx).filter(|_| r.result == fastgate_status::outcome::PASSED);
    let usually = usual.map(fmt::took).unwrap_or_default();
    let waited = run_waited(r).filter(|ms| *ms >= 1000);
    let (pace, against) = match change(run_worked(r), usual) {
        Change::Slower { by, pct } => {
            let pace = if pct >= 25 { Pace::Slower } else { Pace::Even };
            (
                pace,
                format!("{} more than the usual {usually}", fmt::took(by)),
            )
        }
        Change::Faster { by, .. } => (
            Pace::Faster,
            format!("{} less than the usual {usually}", fmt::took(by)),
        ),
        Change::Little { .. } => (Pace::Even, format!("usually {usually}")),
        Change::Same => (Pace::Even, "as long as usual".into()),
        // Only runs that passed are compared, and only with enough of them.
        Change::Unknown => (Pace::Even, String::new()),
    };
    let mut spans = vec![Span::styled(fmt::took(r.whole_ms), t.bold())];
    if let Some(waited) = waited {
        let what = r
            .wait_kind
            .as_deref()
            .and_then(fastgate_status::wait::for_what);
        let what = what.map_or(String::new(), |what| format!(" {what}"));
        let rest = if against.is_empty() {
            ""
        } else {
            "; the rest is"
        };
        let text = format!("waited {} of that{what}{rest}", fmt::took(waited));
        spans.extend([Span::raw("  "), t.span(Role::Dim, text)]);
    }
    if !against.is_empty() {
        let (sign, role) = pace.marked();
        spans.extend([Span::raw("  "), t.span(role, format!("{sign}{against}"))]);
    }
    let lines = flowed(spans, width.saturating_sub(NAME));
    widgets::under(t, ("It took", NAME), lines)
}

/// A command under its heading with its copy button, after an empty line where the box scrolls. A
/// command too long for its line wraps at its words, so no part of it is cut.
pub(super) fn copied(cx: &Cx<'_>, name: &str, command: String, room: Room) -> Vec<Line<'static>> {
    let shown = Shown::Command {
        text: &command,
        note: None,
    };
    let rows = if room.scrolls() { u16::MAX } else { room.rows };
    let mut lines = match room.scrolls() {
        true => vec![Line::default()],
        false => Vec::new(),
    };
    lines.extend(details::command_in(
        cx.theme,
        name,
        shown,
        (room.width, rows),
    ));
    lines
}

/// Why nobody knows what runs, and the command that asks the queue itself.
pub(in crate::pages::now) fn unread(cx: &Cx<'_>, why: &str, room: Room) -> Detail {
    let most = usize::from(room.rows).saturating_sub(1).max(1);
    let mut lines = told_in(cx.theme, ("Why", why), (room.width, NAME), most);
    lines.extend(copied(cx, "Ask it", QUEUE.into(), room));
    lines.truncate(usize::from(room.rows));
    let right = Line::from(cx.theme.span(Role::Warn, "! the queue could not be read"));
    Detail::details(right, lines)
}
