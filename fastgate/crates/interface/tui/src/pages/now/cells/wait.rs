//! The cells of a waiting row: what it waits for, and when it may start.

use super::{clock, names};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::pages::now::live::{self, Starts};
use crate::pages::now::say;
use crate::say::fitting;
use crate::theme::{Role, Theme};
use fastgate_status::wait::for_what;
use fastgate_status::{QueueView, Waiting};
use ratatui::text::Line;

pub(in crate::pages::now) fn cells(cx: &Cx<'_>, w: &Waiting, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let gone = live::gone(q, cx.now_ms);
    let waited = say::rough(w.waited_ms.saturating_add(gone));
    // The box says that these wait, so the sign alone is enough.
    let mut row = vec![Line::from(t.span(Role::Warn, "○"))];
    row.extend(names(
        cx,
        (&w.project, &w.target),
        &w.worktree,
        &w.started_by,
        widths,
    ));
    if cx.page == Width::Compact {
        let room = usize::from(widths.get(4).copied().unwrap_or(0));
        row.push(Line::raw(waits_for(cx, q, w, &waited, room)));
        row.push(starts(t, w, gone, "in "));
        return row;
    }
    let room = usize::from(widths.get(row.len()).copied().unwrap_or(0));
    row.push(Line::raw(short_why(cx, q, w, room)));
    row.push(starts(t, w, gone, ""));
    row.push(Line::raw(waited));
    if cx.page == Width::Wide {
        let threads = match (w.threads_min, w.threads_max) {
            (min, max) if min == max => min.to_string(),
            (min, max) => format!("{min}-{max}"),
        };
        row.push(Line::raw(format!("{threads}, {}", fmt::gib(w.memory))));
        row.push(clock(cx, q.clock.read_at_ms.saturating_sub(w.waited_ms)));
    }
    row
}

/// Why it waits, in the queue's own words where they fit.
pub(in crate::pages) fn why_waits(cx: &Cx<'_>, w: &Waiting, room: usize) -> String {
    let q = cx.queue();
    q.map_or_else(|_| String::new(), |q| short_why(cx, q, w, room))
}

/// `waited 48s for memory`, or the queue's own words for what this view has no words for.
fn waits_for(cx: &Cx<'_>, q: &QueueView, w: &Waiting, waited: &str, room: usize) -> String {
    match w.kind.as_deref().and_then(for_what) {
        Some(what) => {
            let text = format!("{waited} {what}");
            fitting(&[format!("waited {text}"), text], room)
        }
        None => why(cx, q, w),
    }
}

/// The queue's own words, without those that only the detail has room for.
fn why(cx: &Cx<'_>, q: &QueueView, w: &Waiting) -> String {
    say::reason(cx, q, &w.why).replace(" of fastgate's budget", "")
}

/// The queue's words where they fit; else their first part, `it needs 12.0 GiB`; else only
/// what it waits for. The detail has them all.
fn short_why(cx: &Cx<'_>, q: &QueueView, w: &Waiting, room: usize) -> String {
    let whole = why(cx, q, w);
    let first = whole.split(" and ").next().unwrap_or(&whole).to_owned();
    let what = w
        .kind
        .as_deref()
        .and_then(for_what)
        .unwrap_or("")
        .to_owned();
    fitting(&[whole, first, what], room)
}

fn starts(t: &Theme, w: &Waiting, gone: u64, before: &str) -> Line<'static> {
    Line::from(match live::starts(w, gone) {
        Starts::Now => t.span(Role::Text, "now"),
        Starts::Soon => t.span(Role::Text, "any moment"),
        Starts::In(ms) => t.span(Role::Text, format!("{before}{}", say::about(ms))),
        Starts::Unknown => t.span(Role::Dim, fmt::UNKNOWN),
    })
}
