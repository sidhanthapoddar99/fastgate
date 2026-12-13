//! The columns and the cells of the list.

use super::rows::Row;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::speed::Change;
use crate::model::sum::Sum;
use crate::model::totals::{Range, Split, target_threads};
use crate::pages::{Column, Section, Sort};
use crate::say::fitting;
use crate::theme::Role;
use crate::widgets::{bar, dash, strip};
use ratatui::text::{Line, Span};

pub(super) const SORTS: &[Sort] = &[
    Sort::up("Project"),
    Sort::up("Target"),
    Sort::down("Usual"),
    Sort::down("Against before"),
    Sort::down("Runs"),
    Sort::down("Saved"),
];

/// `tests`: whether the first section has rows. Without it the checks bring the heads.
pub(super) fn sections(cx: &Cx<'_>, tests: bool) -> Vec<Section> {
    vec![
        Section::list(columns(cx)),
        Section::new(Some("Checks".into()), !tests, columns(cx)),
    ]
}

fn columns(cx: &Cx<'_>) -> Vec<Column> {
    if cx.width == Width::Compact {
        return vec![
            Column::left("Project", 9),
            Column::left("Target", 13),
            Column::right("Usual", 7),
            Column::left("7 days", 7),
            Column::left("Against before", 17),
            Column::rest("▓built █test"),
        ];
    }
    let wide = cx.width == Width::Wide;
    let against = match cx.scope.range {
        Range::Today => "Against the day before",
        Range::Week => "Against the week before",
        Range::Month => "Against 30 days before",
    };
    let mut columns = vec![
        Column::left("Project", if wide { 12 } else { 9 }),
        Column::left("Target", if wide { 22 } else { 14 }),
        Column::right("Usual", 7),
        Column::right("Slow runs", 9),
        Column::left("7 days", 7),
        Column::left("Against before", 23).headed(against),
        Column::rest("▓ built █ tested"),
        Column::right("Runs", 5),
        Column::right("Saved", 7),
    ];
    if wide {
        columns.push(Column::right("Threads", 7));
        columns.push(Column::right("Wrote a run", 11));
    }
    columns
}

pub(super) fn cells(cx: &Cx<'_>, row: &Row, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let s = &row.speed;
    let compact = cx.width == Width::Compact;
    let width = |at: usize| widths.get(at).copied().unwrap_or_default();
    let usual = match (s.usual, s.whole_runs) {
        (Some(ms), _) => Line::raw(fmt::took(ms)),
        (None, 0) => Line::from(dash(t)),
        (None, n) => Line::from(t.span(Role::Dim, fmt::count(n as u64, "run", "runs"))),
    };
    let week = Line::from(t.span(Role::Measure, strip::around(&s.week, s.before)));
    let mut cells = vec![Line::raw(row.project.clone()), Line::raw(s.target.clone())];
    cells.push(usual);
    if compact {
        cells.extend([week, against(cx, row, width(4)), split(cx, row, width(5))]);
        return cells;
    }
    let slow = s.slow.map(fmt::took).map(Line::raw);
    cells.extend([
        slow.unwrap_or_else(|| Line::from(dash(t))),
        week,
        against(cx, row, width(5)),
        split(cx, row, width(6)),
        Line::raw(fmt::number(s.totals.runs)),
        saved(cx, row, width(8)),
    ]);
    if cx.width == Width::Wide {
        cells.push(threads(cx, row));
        cells.push(written(cx, row));
    }
    cells
}

fn against(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
    let t = cx.theme;
    let s = &row.speed;
    let moved = |sign: &str, by: u64, word: &str, pct: u32| {
        let by = fmt::took(by);
        // From ten times as long on, a share says less than the two times themselves.
        if pct >= 1_000 {
            return format!("{sign} {by} {word}");
        }
        let texts = [
            format!("{sign} {by} {word}, {pct}%"),
            format!("{sign} {by}, {pct}%"),
        ];
        fitting(&texts, usize::from(width))
    };
    Line::from(match s.change {
        Change::Slower { by, pct } => t.span(Role::Warn, moved("▲", by, "slower", pct)),
        Change::Faster { by, pct } => Span::raw(moved("▼", by, "faster", pct)),
        Change::Little { pct, .. } => {
            let by = s.change.plain().unwrap_or_default();
            Span::raw(format!("{by}, {pct}%"))
        }
        Change::Same => t.span(Role::Dim, "about the same"),
        Change::Unknown if s.usual.is_none() => t.span(Role::Dim, "too few runs"),
        Change::Unknown => t.span(Role::Dim, no_before(row)),
    })
}

/// Built and tested of all the time it took.
fn split(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
    let (t, sums) = (cx.theme, &row.speed.totals);
    if !row.is_test() || sums.runs == 0 {
        return Line::from(dash(t));
    }
    // The time of a plain command counts as testing, but not when it never passed.
    let ended = |s: &Split| !s.untold || row.speed.whole_runs > 0;
    let Some(s) = Split::of(sums).filter(ended) else {
        return Line::from(bar::bar(t, None, width));
    };
    Line::from(bar::split(t, s.built, s.tested, s.whole(), width))
}

fn saved(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
    let saved = &row.speed.totals.saved_ms;
    if saved.unknown() {
        return Line::from(cx.theme.span(Role::Dim, fmt::UNKNOWN));
    }
    if saved.known == 0 && saved.exact() {
        return Line::raw("0");
    }
    let whole = |ms: u64| match ms / 60_000 {
        minutes @ ..60 => format!("{minutes}m"),
        minutes => format!("{}h", fmt::number(minutes / 60)),
    };
    let texts = [saved.show(fmt::took), saved.show(whole)];
    Line::raw(fitting(&texts, usize::from(width)))
}

fn threads(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let t = cx.theme;
    if !row.is_test() || row.speed.totals.runs == 0 {
        return Line::from(dash(t));
    }
    match target_threads(&row.speed.totals).cell(fmt::threads) {
        Some(text) => Line::raw(text),
        None => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
    }
}

/// What one run wrote, over all its runs. With some not measured it is a floor.
fn written(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let sums = &row.speed.totals;
    if sums.runs == 0 {
        return Line::from(dash(cx.theme));
    }
    let a_run = Sum {
        known: sums.written.known / sums.runs,
        ..sums.written
    };
    let text = a_run.show(fmt::disk);
    match a_run.unknown() {
        true => Line::from(cx.theme.span(Role::Dim, text)),
        false => Line::raw(text),
    }
}

/// Why it has nothing to compare with, in words that fit under "Against before".
fn no_before(row: &Row) -> &'static str {
    match (row.speed.totals_before.runs, row.before_counted) {
        (0, true) => "no runs before",
        (0, false) => "not counted",
        (_, true) => "too few before",
        (_, false) => "too few counted",
    }
}
