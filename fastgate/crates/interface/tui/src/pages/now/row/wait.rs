//! The detail of a waiting run: why it waits, who holds what it needs, when it may start, and the
//! command that says everything.

use super::ended;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::now::live::{self, Left, Starts};
use crate::pages::now::say;
use crate::pages::{Detail, Room};
use crate::say::{fitting, starter, wait};
use crate::theme::Role;
use crate::widgets::{label, told_in};
use fastgate_status::{QueueView, Running, Waiting};
use ratatui::text::Line;
use std::cmp::Reverse;

/// The names of the lines stand in this many columns.
pub(super) const NAME: u16 = 13;

pub(in crate::pages::now) fn command(w: &Waiting) -> String {
    format!("fastgate queue why {}", w.run)
}

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, w: &Waiting, room: Room) -> Detail {
    let t = cx.theme;
    let Ok(q) = cx.queue() else {
        return Detail::default();
    };
    let rows = usize::from(room.rows);
    let mut lines = block(cx, q, room);
    if w.kind.is_some() {
        let why = say::reason(cx, q, &w.why);
        let most = if rows > 3 { 3 } else { 1 };
        lines.extend(told_in(t, ("Why", &why), (room.width, NAME), most));
    }
    // The start and the command stand under it.
    let free = rows.saturating_sub(lines.len() + 2).max(1);
    lines.extend(holders(cx, q, w, free));
    let starts = starts(q, w, live::gone(q, cx.now_ms));
    lines.push(label(t, "Starts", NAME, vec![t.span(Role::Text, starts)]));
    lines.push(ended::copied(cx, "Full reason", command(w), room.width));
    lines.truncate(rows);
    let title = format!("{} {}", say::waiting(cx, w), standing(w));
    let by = starter::by(&w.started_by).map(|by| format!("started {by}"));
    Detail::new(cx, title, by.unwrap_or_default(), lines)
}

fn standing(w: &Waiting) -> String {
    match (w.place, w.kind.as_deref()) {
        (_, None) => "starts next".into(),
        (0, Some("stalled")) => "has stopped asking".into(),
        (0, _) => "is held back".into(),
        (1, _) => "is first in line".into(),
        (n, _) => format!("is number {n} in line"),
    }
}

/// What stops every start, over everything else that is said of the row.
pub(super) fn block(cx: &Cx<'_>, q: &QueueView, room: Room) -> Vec<Line<'static>> {
    let Some(why) = &q.memory_start_block else {
        return Vec::new();
    };
    let why = say::reason(cx, q, why);
    let texts = [
        format!("! No run can start now: {why}"),
        format!("! No start now: {why}"),
    ];
    let text = fitting(&texts, usize::from(room.width));
    vec![Line::from(cx.theme.span(Role::Warn, text))]
}

fn held_by<'a>(q: &'a QueueView, w: &'a Waiting) -> impl Iterator<Item = &'a Running> {
    q.running.iter().filter(|r| w.holding.contains(&r.run))
}

/// The runs that hold what it needs, the largest first, in at most `most` rows. With one row,
/// only the amount that it waits for has room.
fn holders(cx: &Cx<'_>, q: &QueueView, w: &Waiting, most: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let memory = w.kind.as_deref().and_then(wait) == Some("for memory");
    let mut runs: Vec<&Running> = held_by(q, w).collect();
    runs.sort_by_key(|r| Reverse(if memory { r.memory } else { r.threads.into() }));
    let more = runs.len().saturating_sub(most);
    runs.truncate(most);
    let names: Vec<String> = runs.iter().map(|r| say::running(cx, r)).collect();
    let longest = names.iter().map(|n| fmt::cells(n)).max().unwrap_or(0);
    let rows = runs.iter().zip(names).enumerate();
    rows.map(|(at, (r, name))| {
        let pad = " ".repeat(longest - fmt::cells(&name));
        let threads = fmt::count(r.threads.into(), "thread", "threads");
        let holds = match (most, memory) {
            (1, true) => fmt::gib(r.memory),
            (1, false) => threads,
            _ => format!("{:<20}", format!("{threads}, {}", fmt::gib(r.memory))),
        };
        let (role, ends) = ends(r, live::gone(q, cx.now_ms));
        let mut value = vec![
            t.span(Role::Text, format!("{name}{pad}  {holds}  ")),
            t.span(role, ends),
        ];
        if more > 0 && at + 1 == most {
            value.push(t.span(Role::Dim, format!(", and {more} more")));
        }
        label(t, if at == 0 { "Held by" } else { "" }, NAME, value)
    })
    .collect()
}

fn ends(r: &Running, gone: u64) -> (Role, String) {
    match live::left(r, gone) {
        Left::For(ms) => (Role::Text, format!("{} left", say::about(ms))),
        Left::Over(_) => (Role::Warn, "over its usual time".into()),
        Left::Unknown if !r.holder_alive => (Role::Warn, "stuck".into()),
        Left::Unknown => (Role::Dim, "no usual time".into()),
    }
}

/// When it may start, or why nobody knows.
pub(in crate::pages::now) fn starts(q: &QueueView, w: &Waiting, gone: u64) -> String {
    let why = match live::starts(w, gone) {
        Starts::Now => return "at its next look at the queue".into(),
        Starts::Soon => {
            return "at any moment: what runs before it is past its usual time".into();
        }
        Starts::In(ms) => {
            let ms = say::about(ms);
            return format!("in {ms} at the earliest, by the usual times of what runs now");
        }
        Starts::Unknown if !matches!(w.kind.as_deref(), Some("threads" | "memory" | "floor")) => {
            "the queue cannot time this kind of wait"
        }
        Starts::Unknown if held_by(q, w).any(|r| r.usual_ms.is_none()) => {
            "a run that holds it has no usual time yet"
        }
        Starts::Unknown => "the end of these runs may not free enough",
    };
    format!("nobody knows: {why}")
}
