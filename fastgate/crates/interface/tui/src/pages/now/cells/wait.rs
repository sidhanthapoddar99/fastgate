//! The cells of a waiting row: what it waits for, and when it may start.

use super::{clock, names};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::pages::now::live::{self, Starts};
use crate::pages::now::say;
use crate::say::{fitting, wait};
use crate::theme::{Role, Theme};
use fastgate_status::{QueueView, Waiting};
use ratatui::text::Line;

pub(in crate::pages::now) fn cells(cx: &Cx<'_>, w: &Waiting, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let gone = live::gone(q, cx.now_ms);
    let waited = say::rough(w.waited_ms.saturating_add(gone));
    let mut row = vec![Line::from(vec![
        t.span(Role::Accent, "○"),
        t.span(Role::Text, " waiting"),
    ])];
    row.extend(names(
        cx,
        (&w.project, &w.target),
        &w.worktree,
        &w.started_by,
        widths,
    ));
    if cx.width == Width::Compact {
        let room = usize::from(widths.get(4).copied().unwrap_or(0));
        row.push(Line::raw(waits_for(cx, q, w, &waited, room)));
        row.push(starts(t, w, gone, "in "));
        return row;
    }
    row.push(Line::raw(why(cx, q, w)));
    row.push(starts(t, w, gone, ""));
    row.push(Line::raw(waited));
    if cx.width == Width::Wide {
        let threads = match (w.threads_min, w.threads_max) {
            (min, max) if min == max => min.to_string(),
            (min, max) => format!("{min}-{max}"),
        };
        row.push(Line::raw(format!("{threads}, {}", fmt::gib(w.memory))));
        row.push(clock(cx, q.clock.read_at_ms.saturating_sub(w.waited_ms)));
    }
    row
}

/// `waited 48s for memory`, or the queue's own words for what this view has no words for.
fn waits_for(cx: &Cx<'_>, q: &QueueView, w: &Waiting, waited: &str, room: usize) -> String {
    match w.kind.as_deref().and_then(wait) {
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

fn starts(t: &Theme, w: &Waiting, gone: u64, before: &str) -> Line<'static> {
    Line::from(match live::starts(w, gone) {
        Starts::Now => t.span(Role::Text, "now"),
        Starts::Soon => t.span(Role::Text, "any moment"),
        Starts::In(ms) => t.span(Role::Text, format!("{before}{}", say::about(ms))),
        Starts::Unknown => t.span(Role::Dim, fmt::UNKNOWN),
    })
}
