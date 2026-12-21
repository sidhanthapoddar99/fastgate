//! One suggestion under the table: what it would leave, the steps, the danger, and why.

use super::rules::{Suggestion, about, reuse::LINE};
use crate::cx::Cx;
use crate::fmt;
use crate::model::speed::daily;
use crate::pages::{Detail, Room};
use crate::theme::{Role, Theme};
use crate::widgets::bar::bar;
use crate::widgets::details::{Part, Shown, fitted};
use crate::widgets::strip;
use crate::widgets::{label, told};
use ratatui::text::{Line, Span};

/// The columns of the names.
pub(super) const NAMES: u16 = 10;
/// A bar shorter than this says nothing.
const BAR: u16 = 8;

/// `first`: lines that stand above the rest where there is room for them.
pub(super) fn of(
    cx: &Cx<'_>,
    (rank, s): (usize, &Suggestion),
    first: Vec<Line<'static>>,
    room: Room,
) -> Detail {
    let t = cx.theme;
    // The change it suggests stands whole and first, so the list may cut it.
    let change = format!("{rank}  {}", s.change);
    let mut parts = parts(cx, s, room.width);
    parts.insert(
        0,
        (0, crate::widgets::details::lead(t, &change, room.width)),
    );
    // What the page says of every suggestion gives way first in a short box.
    parts.insert(0, (7, first));
    // The project's dot before the place, as in every list that names it.
    let mut place = Line::from(t.span(Role::Dim, s.place.clone()));
    if let Some(unit) = &s.unit {
        let dot = Span::styled(crate::widgets::DOT, t.project(&unit.project));
        place.spans.splice(0..0, [dot, Span::raw(" ")]);
    }
    Detail::details(place, fitted(parts, room.rows.into()))
}

/// Every part with its rank, in the order in which a person reads them.
fn parts(cx: &Cx<'_>, s: &Suggestion, width: u16) -> Vec<Part> {
    let t = cx.theme;
    let mut parts = vec![(1, super::cells::facts(cx, s, width))];
    if let Some((now, saved)) = s.now.zip(s.saves.time) {
        parts.push((3, target_time(cx, now, saved, width)));
    }
    if let Some(days) = history(cx, s, width) {
        parts.push((3, days));
    }
    if !s.why.is_empty() {
        parts.push((4, told(t, "Why", &s.why, width, NAMES)));
    }
    if let Some(under) = &s.add {
        parts.push((1, to_add(cx, under, width)));
    }
    if let Some(first) = &s.first {
        parts.push((2, block(t, "Try", &first.command, width)));
        if !first.says.is_empty() {
            parts.push((6, told(t, "", first.says, width, NAMES)));
        }
    }
    if let Some(folder) = &s.folder {
        // The whole path, as `c` copies it.
        parts.push((1, block(t, "Folder", folder, width)));
    }
    if let Some((first, rest)) = s.careful {
        let mut lines = told(t, "! Careful", first, width, NAMES);
        lines[0].spans[0].style = t.style(Role::Warn);
        parts.push((0, lines));
        parts.push((5, told(t, "", rest, width, NAMES)));
    }
    parts
}

/// What `c` copies, under a heading with its copy button.
fn block(t: &Theme, name: &str, text: &str, width: u16) -> Vec<Line<'static>> {
    let shown = Shown::Command { text, note: None };
    crate::widgets::details::command(t, name, shown, width)
}

/// The line for the settings, and its table. The file is left out first when room is short.
fn to_add(cx: &Cx<'_>, under: &str, width: u16) -> Vec<Line<'static>> {
    let room = usize::from(width.saturating_sub(NAMES));
    let table = under.split(" in ").next().unwrap_or(under);
    let mut value = vec![Span::styled(LINE, cx.theme.bold())];
    let on_one = |under: &&str| fmt::cells(LINE) + 2 + fmt::cells(under) <= room;
    let Some(fits) = [under, table].into_iter().find(on_one) else {
        let mut lines = vec![label(cx.theme, "Add", NAMES, value)];
        lines.extend(told(cx.theme, "", under, width, NAMES));
        return lines;
    };
    value.push(Span::raw(format!("  {fits}")));
    vec![label(cx.theme, "Add", NAMES, value)]
}

/// What the target takes now, and how much of it would stay.
/// The bar of what is left and its words, or in a narrow detail the words alone, over lines.
fn target_time(cx: &Cx<'_>, now: u64, saved: u64, width: u16) -> Vec<Line<'static>> {
    let left = now.saturating_sub(saved) as f64 / now.max(1) as f64;
    let words = format!(
        "{} a day in this target, up to ~{} less",
        about(now),
        about(saved)
    );
    let text = format!("  {words}");
    let cells = width.saturating_sub(NAMES + fmt::cells(&text) as u16);
    if cells < BAR {
        return told(cx.theme, "Time", &words, width, NAMES);
    }
    let mut value = bar(cx.theme, Some(left), cells.min(60));
    value.push(Span::raw(text));
    vec![label(cx.theme, "Time", NAMES, value)]
}

/// The days of history a strip shows, at most.
const DAYS: usize = 30;

/// How the target's time went: one cell a day for the last 30 days, each the day's middle time of
/// a full run, the oldest first, as Speed's strip. Nothing when fewer than two days had one.
fn history(cx: &Cx<'_>, s: &Suggestion, width: u16) -> Option<Vec<Line<'static>>> {
    let unit = s.unit.as_ref()?;
    let c = cx.commands().ok()?;
    let all: [Option<u64>; DAYS] = daily(c, (&unit.project, &unit.kind, &unit.target));
    let room = usize::from(width.saturating_sub(NAMES)).min(DAYS);
    let days = &all[DAYS - room..];
    let known: Vec<u64> = days.iter().flatten().copied().collect();
    let (Some(first), Some(last)) = (known.first(), known.last()) else {
        return None;
    };
    if known.len() < 2 {
        return None;
    }
    let t = cx.theme;
    let strip = t.span(Role::Measure, strip::around(days, None));
    let words = format!(
        "The last {room} days, a cell each: the middle full run, · none. From {} to {}.",
        fmt::took(*first),
        fmt::took(*last)
    );
    let mut lines = vec![label(t, "Days", NAMES, vec![strip])];
    lines.extend(told(t, "", &words, width, NAMES));
    Some(lines)
}
