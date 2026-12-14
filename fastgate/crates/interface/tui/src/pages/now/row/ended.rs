//! The detail of a run that ended: what broke in it, how its time compares, and the command that
//! does it again. And the row that says why the queue is not known.

use super::wait::NAME;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::runs::{outcome, run_ended, run_name, run_usual, run_waited, run_worked};
use crate::model::speed::{Change, change};
use crate::pages::now::say;
use crate::pages::opened::fault;
use crate::pages::{Copied, Detail, Room};
use crate::say::{cause, starter};
use crate::theme::Role;
use crate::widgets::{self, told_in};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// Says everything about the queue, also why it cannot be read.
pub(in crate::pages::now) const QUEUE: &str = "fastgate queue";

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &CommandRun, room: Room) -> Detail {
    let t = cx.theme;
    let time = &cx.facts.time;
    let (sign, word, role) = outcome(&r.result);
    let name = say::full_name(cx, &r.project, &run_name(r), &r.worktree);
    let title = vec![
        Span::raw(format!("{name}  ")),
        t.span(role, format!("{sign} {word}")),
    ];
    let rows = usize::from(room.rows);
    let took = took(cx, r, room.width);
    let again = again(cx, r, room.width);
    // The time and the command stand under what broke.
    let under = again.len() + took.len();
    let mut lines = broke(cx, r, room.width, rows.saturating_sub(under));
    lines.extend(took);
    lines.extend(again);
    let left = rows.saturating_sub(lines.len());
    let of = super::history::command(r);
    lines.extend(super::history::lines(
        cx,
        &run_name(r),
        &of,
        room.width,
        left,
    ));
    lines.truncate(rows);
    let (at, ago) = (time.when(run_ended(r)), time.ago(run_ended(r)));
    // Before this machine's clock is read there is only how long ago.
    let when = match at.ends_with(" ago") {
        true => format!("ended {ago}"),
        false => format!("ended {at}, {ago}"),
    };
    let by = starter::by(&r.started_by);
    let whole = match &by {
        Some(by) => format!("{when}, {by}"),
        None => when,
    };
    // Beside the title where it fits. Else only who started it, as the row has the time, and
    // where even that does not fit, the row's own columns say both.
    let beside = usize::from(room.width).saturating_sub(fmt::cells(&name) + fmt::cells(word) + 8);
    let when = [Some(whole), by]
        .into_iter()
        .flatten()
        .find(|text| fmt::cells(text) <= beside)
        .unwrap_or_default();
    Detail {
        title: Line::from(title),
        right: Line::from(t.span(Role::Dim, when)),
        lines,
    }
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

/// How its time compares, and how much of it was the wait, which no usual time has in it, wrapped
/// in the detail's width. Nothing when that is only the time, which the row says already.
fn took(cx: &Cx<'_>, r: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let usual = run_usual(r, cx.runs()).filter(|_| r.result == "passed");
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
        None if r.result == "passed" => whole,
        None => return Vec::new(),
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
    let rerun = Copied::run(r, None);
    let line = rerun.line(cx, ("Run it again", NAME), width);
    match &rerun {
        // Only a whole line keeps the worktree's word, so it stays one line where that fits.
        Copied::Text { text, .. } if line.width() > usize::from(width) || cut(&line, text) => {
            copied(cx, "Run it again", text.clone(), width)
        }
        _ => vec![line],
    }
}

/// Whether the line lost the end of the command.
fn cut(line: &Line<'_>, command: &str) -> bool {
    !widgets::plain(&line.spans).contains(command)
}

/// Why nobody knows what runs, and the command that asks the queue itself.
pub(in crate::pages::now) fn unread(cx: &Cx<'_>, why: &str, room: Room) -> Detail {
    let most = usize::from(room.rows).saturating_sub(1).max(1);
    let mut lines = told_in(cx.theme, ("Why", why), (room.width, NAME), most);
    lines.extend(copied(cx, "Ask it", QUEUE.into(), room.width));
    lines.truncate(usize::from(room.rows));
    Detail::new(cx, "The queue could not be read", String::new(), lines)
}
