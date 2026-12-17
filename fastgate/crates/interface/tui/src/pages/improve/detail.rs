//! One suggestion under the table: what it would leave, the steps, the danger, and why.

use super::rules::{Suggestion, about, reuse::LINE};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::{label, told};
use ratatui::text::{Line, Span};

/// The columns of the names.
pub(super) const NAMES: u16 = 10;
/// A bar shorter than this says nothing.
const BAR: u16 = 8;

/// Lines that stay together. Those with the highest number go first when room is short.
type Part = (u8, Vec<Line<'static>>);

/// `first`: lines that stand above the rest and are never left out.
pub(super) fn of(
    cx: &Cx<'_>,
    (rank, s): (usize, &Suggestion),
    first: Vec<Line<'static>>,
    room: Room,
) -> Detail {
    let t = cx.theme;
    // A title too long for the box's edge stands whole inside it, so the list may cut it.
    let title = format!("{rank}  {}", s.change);
    let mut parts = parts(cx, s, room.width);
    if !first.is_empty() {
        parts.insert(0, (0, first));
    }
    // The project's dot before the place, as in every list that names it.
    let mut place = Line::from(t.span(Role::Dim, s.place.clone()));
    if let Some(unit) = &s.unit {
        let dot = Span::styled(crate::widgets::DOT, t.project(&unit.project));
        place.spans.splice(0..0, [dot, Span::raw(" ")]);
    }
    Detail {
        title: Line::raw(title),
        right: place,
        lines: fitted(parts, room.rows.into()),
        hints: Vec::new(),
    }
}

/// Drops whole parts until the rest fits, and sets them apart when there is room for that.
fn fitted(mut parts: Vec<Part>, rows: usize) -> Vec<Line<'static>> {
    let count = |parts: &[Part]| parts.iter().map(|(_, lines)| lines.len()).sum::<usize>();
    while count(&parts) > rows && parts.len() > 1 {
        let last = (0..parts.len()).max_by_key(|at| parts[*at].0);
        parts.remove(last.unwrap_or(0));
    }
    let apart = count(&parts) + parts.len() <= rows + 1;
    let mut lines = Vec::new();
    for (_, part) in parts {
        if apart && !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(part);
    }
    lines.truncate(rows);
    lines
}

/// Every part with its rank, in the order in which a person reads them.
fn parts(cx: &Cx<'_>, s: &Suggestion, width: u16) -> Vec<Part> {
    let t = cx.theme;
    let mut parts = Vec::new();
    if let Some((now, saved)) = s.now.zip(s.saves.time) {
        parts.push((3, target_time(cx, now, saved, width)));
    }
    if !s.why.is_empty() {
        parts.push((4, told(t, "Why", &s.why, width, NAMES)));
    }
    if let Some(under) = &s.add {
        parts.push((1, to_add(cx, under, width)));
    }
    if let Some(first) = &s.first {
        let lines =
            crate::widgets::commands(t, ("Try", NAMES), first.command.clone(), width, false);
        parts.push((2, lines));
        if !first.says.is_empty() {
            parts.push((6, told(t, "", first.says, width, NAMES)));
        }
    }
    if let Some(folder) = &s.folder {
        let path = cx.facts.names.path(folder);
        parts.push((
            1,
            crate::widgets::commands(t, ("Folder", NAMES), path, width, false),
        ));
    }
    if let Some((first, rest)) = s.careful {
        let mut lines = told(t, "! Careful", first, width, NAMES);
        lines[0].spans[0].style = t.style(Role::Warn);
        parts.push((0, lines));
        parts.push((5, told(t, "", rest, width, NAMES)));
    }
    parts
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
