//! A place's weekly gains and losses, or the two sides of a pair.

use super::rows::{growth, measured, path, times};
use super::{Report, Tab};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::details::{self, Shown};
use crate::widgets::{bar, wrapped};
use fastgate_quality::{Pair, Place, Week};
use ratatui::text::{Line, Span};

pub(super) fn draw(
    cx: &Cx<'_>,
    report: &Report<'_>,
    at: usize,
    room: Room,
    command: Option<&str>,
) -> Detail {
    let mut lines = match cx.scope.code_tab {
        Tab::HardPlaces => place(cx, report, &report.code.places[at], room.width),
        Tab::Together => pair(cx, &report.code.pairs[at], room.width),
    };
    if let Some(text) = command {
        let shown = Shown::Command { text, note: None };
        lines.push(Line::default());
        lines.extend(details::command(cx.theme, "Command", shown, room.width));
    }
    lines.truncate(room.rows.into());
    Detail::details(Line::default(), lines)
}

fn place(cx: &Cx<'_>, report: &Report<'_>, p: &Place, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = details::lead(t, &crate::clean::text(&p.path), width);
    let changed = fmt::count(p.changes as u64, "commit", "commits");
    let size = fmt::count(p.lines, "line", "lines");
    let facts = format!("{size} · {changed} · growth ");
    let grew = measured(cx, p.grew().map(growth));
    let mut facts = Line::from(vec![Span::raw(facts), grew]);
    let waits = t.span(Role::Dim, "An edit waits  ");
    let wait = Line::from(vec![waits, measured(cx, report.wait(p))]);
    if facts.width() + 3 + wait.width() <= usize::from(width) {
        facts.push_span(Span::raw("   "));
        facts.extend(wait.spans);
        lines.push(facts);
    } else {
        lines.extend([facts, wait]);
    }
    lines.push(Line::default());
    if p.weeks.is_empty() {
        let why = "Git could not count the changes in lines for this file.";
        lines.extend(wrapped(t, Role::Dim, why, width));
    } else {
        lines.push(details::heading(t, "Growth by week", width));
        lines.extend(weeks(cx, &p.weeks, width));
    }
    lines.push(Line::default());
    lines.push(details::heading(t, "Changed with it", width));
    lines.extend(others(cx, &report.code.pairs, &p.path, width));
    lines
}

fn others(cx: &Cx<'_>, pairs: &[Pair], name: &str, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let others = pairs.iter().filter_map(|pair| {
        let at = pair.paths.iter().position(|file| file == name)?;
        let count = times(pair);
        let taken = u16::try_from(count.len() + 2).unwrap_or(width);
        let other = path(&pair.paths[1 - at], width.saturating_sub(taken));
        Some(Line::from(vec![
            t.span(Role::Dim, format!("{count}  ")),
            Span::raw(other),
        ]))
    });
    let mut lines: Vec<_> = others.collect();
    if lines.is_empty() {
        lines.push(Line::from(t.span(Role::Dim, "No pair in these days.")));
    }
    lines
}

/// The bar shows the size of the change. The sign says which way it went, with or without colour.
fn weeks(cx: &Cx<'_>, weeks: &[Week], width: u16) -> Vec<Line<'static>> {
    let largest = weeks
        .iter()
        .map(|w| w.grew().unsigned_abs())
        .max()
        .unwrap_or(0);
    let cells = fmt::number(largest).len() + 1;
    let taken = u16::try_from(cells + 11).unwrap_or(width);
    let bar_width = width.saturating_sub(taken).min(48);
    let line = |week: &Week| {
        let time = &cx.facts.time;
        let date = time
            .date(week.start_ms)
            .unwrap_or_else(|| time.short(week.start_ms));
        let grew = week.grew();
        let share = grew.unsigned_abs() as f64 / largest.max(1) as f64;
        let mut line = Line::from(cx.theme.span(Role::Dim, format!("{date:<7}  ")));
        line.extend(bar::bar(cx.theme, Some(share), bar_width));
        line.push_span(Span::raw(format!("  {:>cells$}", growth(grew))));
        line
    };
    weeks.iter().map(line).collect()
}

fn pair(cx: &Cx<'_>, pair: &Pair, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = Vec::new();
    for (file, n) in pair.paths.iter().zip(pair.changes) {
        lines.extend(details::lead(t, &crate::clean::text(file), width));
        let changes = fmt::count(n as u64, "change", "changes");
        lines.push(Line::from(t.span(Role::Dim, changes)));
        lines.push(Line::default());
    }
    let together = format!("Changed together {}.", times(pair));
    lines.extend(wrapped(t, Role::Text, &together, width));
    let meaning = "One job may be spread over these two parts of the project.";
    lines.extend(wrapped(t, Role::Text, meaning, width));
    lines
}
