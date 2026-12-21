//! The columns and the cells of the list.

use super::rows::Row;
use crate::cx::Cx;
use crate::fmt;
use crate::model::speed::Change;
use crate::model::sum::Sum;
use crate::model::totals::{Range, Split, target_threads};
use crate::pages::{Column, Section, Size, Sort};
use crate::say::fitting;
use crate::theme::{Phase, Role};
use crate::widgets::{bar, dash, dotted, label, strip};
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
        Section::new(Some("Tests".into()), true, columns(cx)),
        Section::new(Some("Checks".into()), !tests, columns(cx)),
    ]
}

/// The split column is no use in fewer cells.
const SPLIT: u16 = 12;

/// Whether the list leaves facts to the detail: where the full set of columns does not fit.
pub(super) fn short(cx: &Cx<'_>) -> bool {
    !holds(&full(cx, false), cx.list)
}

/// Whether the columns, their gaps and a split of `SPLIT` cells fit in `room`.
fn holds(columns: &[Column], room: u16) -> bool {
    let gaps = crate::shell::layout::gap(room) * (columns.len() as u16).saturating_sub(1);
    let fixed = columns.iter().map(|c| match c.size {
        Size::Cells(n) => n,
        Size::Rest => SPLIT,
    });
    fixed.sum::<u16>() + gaps <= room
}

/// The cells inside its box the list needs for its core columns: the names, the usual time, the
/// week and the change. The split is a bar, which goes first. A target keeps 12 cells, which hold
/// most targets' names whole. The detail stands beside the list only where the list keeps them.
pub(super) fn least() -> u16 {
    let core = [
        Column::left("Project", 11),
        Column::left("Target", 12),
        Column::right("Usual", 6),
        Column::left("7 days", 7),
        Column::left("Change", 7),
    ];
    crate::shell::layout::needs(&core)
}

/// The names, the usual time, the week and the change in a sign and a time, and where there is
/// room the split. The detail says the rest.
fn short_columns(cx: &Cx<'_>) -> Vec<Column> {
    let mut columns = vec![
        Column::left("Project", 11),
        Column::rest("Target"),
        Column::right("Usual", 6),
        Column::left("7 days", 7),
        Column::left("Change", 7).headed("Against"),
    ];
    if !cx.narrow() {
        columns.push(Column::left("▓built █test", 12));
    }
    columns
}

fn columns(cx: &Cx<'_>) -> Vec<Column> {
    if short(cx) {
        return short_columns(cx);
    }
    full(cx, wide(cx))
}

/// Whether the threads and what a run wrote fit too.
fn wide(cx: &Cx<'_>) -> bool {
    holds(&full(cx, true), cx.list)
}

fn full(cx: &Cx<'_>, wide: bool) -> Vec<Column> {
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
    let width = |at: usize| widths.get(at).copied().unwrap_or_default();
    let usual = match (s.usual, s.whole_runs) {
        (Some(ms), _) => Line::raw(fmt::took(ms)),
        (None, 0) => Line::from(dash(t)),
        (None, n) => Line::from(t.span(Role::Dim, fmt::count(n as u64, "run", "runs"))),
    };
    let week = Line::from(t.span(Role::Measure, strip::around(&s.week, s.before)));
    if short(cx) {
        let project = dotted(Some(t.project(&s.project)), row.project.clone());
        let target = Line::raw(s.target.clone());
        let mut cells = vec![project, target, usual, week, change(cx, row, width(4))];
        if !cx.narrow() {
            cells.push(split(cx, row, width(5)));
        }
        return cells;
    }
    let mut cells = vec![Line::raw(row.project.clone()), Line::raw(s.target.clone())];
    cells.push(usual);
    let slow = s.slow.map(fmt::took).map(Line::raw);
    cells.extend([
        slow.unwrap_or_else(|| Line::from(dash(t))),
        week,
        against(cx, row, width(5)),
        split(cx, row, width(6)),
        Line::raw(fmt::number(s.totals.runs)),
        saved(cx, row, width(8)),
    ]);
    if wide(cx) {
        cells.push(threads(cx, row));
        cells.push(written(cx, row));
    }
    cells
}

/// The change in a sign and a time, `▲ 41s`, or only the sign where the time has no room. A
/// change under a second is `+0.5s`, `≈` is about the same, and `–` nothing to compare with; the
/// detail has the words.
fn change(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
    let t = cx.theme;
    let s = &row.speed;
    let moved = |sign: &str, by: u64| {
        fitting(
            &[format!("{sign} {}", fmt::took(by)), sign.into()],
            usize::from(width),
        )
    };
    Line::from(match s.change {
        Change::Slower { by, .. } => t.span(Role::Warn, moved("▲", by)),
        Change::Faster { by, .. } => Span::raw(moved("▼", by)),
        // Under a second it gets no mark, but it is named where it fits.
        Change::Little { .. } => {
            let by = s.change.plain().unwrap_or_default();
            t.span(Role::Dim, fitting(&[by, "≈".into()], usize::from(width)))
        }
        Change::Same => t.span(Role::Dim, "≈"),
        Change::Unknown => t.span(Role::Dim, "–"),
    })
}

/// What a narrow list leaves to the detail, each fact with its name.
pub(super) fn told_beside(cx: &Cx<'_>, row: &Row, (width, name): (u16, u16)) -> Vec<Line<'static>> {
    let t = cx.theme;
    let s = &row.speed;
    let room = width.saturating_sub(name);
    let slow = s
        .slow
        .map(fmt::took)
        .map(Line::raw)
        .unwrap_or_else(|| Line::from(dash(t)));
    let mut lines = vec![
        label(t, "Against", name, against(cx, row, room).spans),
        label(t, "Slow runs", name, slow.spans),
    ];
    // Only beside the detail does the row leave out the split.
    if row.is_test() && cx.narrow() {
        const LEGEND: &str = "  ▓ built █ tested";
        let split = split(
            cx,
            row,
            room.saturating_sub(fmt::cells(LEGEND) as u16).clamp(4, 24),
        );
        // Each sign in its part's colour, as the bar beside it draws it.
        let sign = |phase: Phase| Span::styled(t.fill(phase), t.phase(phase));
        let legend = vec![
            Span::raw("  "),
            sign(Phase::Built),
            t.span(Role::Dim, " built "),
            sign(Phase::Tested),
            t.span(Role::Dim, " tested"),
        ];
        lines.push(label(
            t,
            "Split",
            name,
            split.spans.into_iter().chain(legend).collect(),
        ));
    }
    let runs = Line::raw(fmt::number(s.totals.runs));
    lines.push(label(t, "Runs", name, runs.spans));
    lines.push(label(t, "Saved", name, saved(cx, row, room).spans));
    lines
}

pub(super) fn against(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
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
