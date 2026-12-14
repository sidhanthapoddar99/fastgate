//! The Runs tab: a bar per hour, day or week of what the graph counts, in parts by who started
//! the runs, by project or by result, and one row per bar with its numbers.

use super::data::Data;
use super::say::{self, amount, measured, who};
use super::sums::{Slot, Sums};
use super::timeline::{self, slot};
use crate::cx::Cx;
use crate::fmt;
use crate::model::look::{Colour, Measure};
use crate::pages::{Column, Detail, Room, Section};
use crate::theme::{Role, Theme};
use crate::widgets::chart::{Axes, scaled};
use crate::widgets::label;
use crate::widgets::stacks::{Bar, bars, cursor};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// The column of the names in the detail.
const NAME: u16 = 12;
/// The names of the parts, with their dot.
const PART: u16 = 15;
/// Parts named in the key on the box's edge.
const KEYED: usize = 4;

pub(super) fn rows(cx: &Cx<'_>) -> u16 {
    match cx.page {
        crate::cx::Width::Wide => 16,
        _ => 12,
    }
}

pub(super) fn graph(cx: &Cx<'_>, data: &Data, room: Room, at: Option<usize>) -> Option<Detail> {
    let (t, look) = (cx.theme, cx.scope.look);
    // The cursor's line gives way first, then the time under the bars.
    let (rows, marked, timed) = match room.rows {
        0..=1 => return None,
        2 => (2, false, false),
        3 => (2, false, true),
        n => (n - 2, true, true),
    };
    let (cells, spacing) = timeline::spacing(data, room.width);
    let top = data.top(look.measure);
    let columns: Vec<Bar> = data
        .slots
        .iter()
        .map(|s| s.held.then(|| parts(t, data, s, look.colour, look.measure)))
        .collect();
    let lines = timeline::padded(bars(t, &columns, top as f64, rows, spacing), cells);
    let axes = Axes::scale(amount(look.measure, top), amount(look.measure, top / 2));
    let mut lines = scaled(t, lines, &axes);
    if marked {
        lines.push(cursor(t, timeline::cursor(data, at), spacing));
    }
    if timed {
        lines.push(timeline::axis(cx, t, data, cells));
    }
    let what = format!("{} {}", say::name_of(look.measure), timeline::each(data));
    let title = match (look.colour, look.measure) {
        (Colour::Result, m) if m != Measure::Runs => format!("{what}, results split runs only"),
        (colour, _) => format!("{what}, {}", colour.name()),
    };
    Some(Detail {
        title: Line::raw(title),
        right: key(t, data, look.colour),
        lines,
    })
}

/// The parts of one bar, in the same order in every bar.
fn parts(t: &Theme, data: &Data, s: &Slot, colour: Colour, measure: Measure) -> Vec<(f64, Style)> {
    let of = |sums: &Sums| sums.value(measure).unwrap_or(0) as f64;
    match (colour, measure) {
        (Colour::Starter, _) => data
            .starters
            .iter()
            .filter_map(|st| Some((of(s.starters.get(&st.name)?), say::colour(t, &st.name))))
            .collect(),
        (Colour::Project, _) => s
            .projects
            .iter()
            .map(|(p, sums)| (of(sums), t.project(p)))
            .collect(),
        (Colour::Result, Measure::Runs) => vec![
            (s.all.passed as f64, t.style(Role::Ok)),
            (s.all.failed as f64, t.style(Role::Bad)),
            (s.all.interrupted as f64, t.style(Role::Warn)),
            (s.all.not_run as f64, t.style(Role::Dim)),
        ],
        (Colour::Result, _) => vec![(of(&s.all), t.style(Role::Measure))],
    }
}

/// The key on the edge: who, which projects, or the result signs.
fn key(t: &Theme, data: &Data, colour: Colour) -> Line<'static> {
    let mut line = Line::default();
    let mut add = |dot: Style, name: String| {
        if !line.spans.is_empty() {
            line.push_span(Span::raw("  "));
        }
        line.push_span(Span::styled("● ", dot));
        line.push_span(t.span(Role::Dim, name));
    };
    match colour {
        Colour::Starter => {
            for st in data.starters.iter().take(KEYED) {
                add(say::colour(t, &st.name), say::name(&st.name));
            }
        }
        Colour::Project => {
            let mut names: Vec<&String> =
                data.slots.iter().flat_map(|s| s.projects.keys()).collect();
            names.sort();
            names.dedup();
            for name in names.into_iter().take(KEYED) {
                add(t.project(name), name.clone());
            }
        }
        Colour::Result => {
            return Line::from(vec![
                t.span(Role::Ok, "✓ passed  "),
                t.span(Role::Bad, "✗ failed  "),
                t.span(Role::Warn, "! stopped"),
            ]);
        }
    }
    line
}

pub(super) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let columns = match super::few(cx) {
        true => vec![
            Column::rest("When"),
            Column::right("Runs", 6),
            Column::right("Red", 5),
            Column::right("Time", 8),
        ],
        false => vec![
            Column::rest("When"),
            Column::right("Runs", 6),
            Column::right("Red", 5),
            Column::right("Tests run", 10),
            Column::right("Time", 9),
            Column::right("Processor", 10),
            Column::right("Saved", 8),
        ],
    };
    vec![Section::new(Some("Each one".into()), true, columns)]
}

pub(super) fn cells(cx: &Cx<'_>, data: &Data, at: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Some(s) = slot(data, at) else {
        return Vec::new();
    };
    let when = Line::raw(say::slot(cx, s.span));
    if !s.held {
        return vec![when, super::say::missing(t)];
    }
    let a = &s.all;
    let red = match a.red() {
        0 => Line::from(t.span(Role::Dim, "0")),
        n => Line::from(t.span(Role::Bad, format!("✗{n}"))),
    };
    let mut cells = vec![when, Line::raw(fmt::number(a.runs)), red];
    if !super::few(cx) {
        cells.push(measured_cell(t, a, Measure::Tests));
    }
    cells.push(Line::raw(fmt::took(a.whole_ms)));
    if !super::few(cx) {
        cells.push(measured_cell(t, a, Measure::Cpu));
        cells.push(Line::raw(fmt::took(a.saved_ms)));
    }
    cells
}

/// A measure in a cell: the amount, `+` when some runs are not counted, or `unknown`.
fn measured_cell(t: &Theme, a: &Sums, measure: Measure) -> Line<'static> {
    match a.value(measure) {
        None => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
        Some(v) if a.unknown(measure) > 0 => Line::raw(format!("{}+", amount(measure, v))),
        Some(v) => Line::raw(amount(measure, v)),
    }
}

pub(super) fn detail(cx: &Cx<'_>, data: &Data, at: usize, room: Room) -> Detail {
    let t = cx.theme;
    let Some(s) = slot(data, at) else {
        return Detail::default();
    };
    let title = say::slot(cx, s.span);
    if !s.held {
        let line = Line::from(t.span(Role::Dim, "The store has no numbers this far back."));
        return Detail::new(cx, title, "", vec![line]);
    }
    let a = &s.all;
    let mut lines = vec![
        label(t, "Runs", NAME, results(t, a)),
        label(t, "Tests run", NAME, measured(t, a, Measure::Tests).spans),
        label(t, "Time", NAME, vec![Span::raw(fmt::took(a.whole_ms))]),
        label(t, "Parts", NAME, time(t, a)),
        label(t, "Processor", NAME, measured(t, a, Measure::Cpu).spans),
        label(t, "Saved", NAME, vec![Span::raw(fmt::took(a.saved_ms))]),
    ];
    let measure = cx.scope.look.measure;
    let whole = a.value(measure).unwrap_or(0);
    let bar = usize::from(room.width.saturating_sub(PART + 18)).clamp(4, 24);
    lines.push(Line::default());
    lines.push(Line::from(t.span(
        Role::Dim,
        format!("{} by who started them", say::name_of(measure)),
    )));
    for (name, sums) in by_size(&s.starters, measure) {
        lines.push(part_line(
            t,
            (who(t, name), say::colour(t, name)),
            sums,
            (measure, whole, bar),
        ));
    }
    // The projects only when all of them and their head fit.
    let room_left = usize::from(room.rows).saturating_sub(lines.len());
    if s.projects.len() > 1 && room_left >= s.projects.len() + 2 {
        lines.push(Line::default());
        lines.push(Line::from(
            t.span(Role::Dim, format!("{} by project", say::name_of(measure))),
        ));
        for (name, sums) in by_size(&s.projects, measure) {
            let named = crate::widgets::dotted(Some(t.project(name)), name.clone());
            lines.push(part_line(
                t,
                (named, t.project(name)),
                sums,
                (measure, whole, bar),
            ));
        }
    }
    lines.truncate(usize::from(room.rows));
    Detail::new(cx, title, format!("{} runs", fmt::number(a.runs)), lines)
}

fn by_size(
    parts: &std::collections::BTreeMap<String, Sums>,
    measure: Measure,
) -> Vec<(&String, &Sums)> {
    let mut all: Vec<(&String, &Sums)> = parts.iter().collect();
    all.sort_by_key(|(_, s)| std::cmp::Reverse(s.value(measure).unwrap_or(0)));
    all
}

/// `● Codex      12  ━━━━────  40%`.
fn part_line(
    t: &Theme,
    (name, style): (Line<'static>, Style),
    sums: &Sums,
    (measure, whole, bar): (Measure, u64, usize),
) -> Line<'static> {
    let mut line = crate::widgets::filled(name, PART, crate::pages::Side::Left);
    let value = sums.value(measure);
    let text = value.map_or_else(|| fmt::UNKNOWN.to_owned(), |v| amount(measure, v));
    line.push_span(Span::raw(format!("{text:>9}  ")));
    line.spans
        .extend(say::share_bar(t, (value.unwrap_or(0), whole), bar, style));
    let share = say::share(value.unwrap_or(0), whole);
    line.push_span(t.span(Role::Dim, format!(" {share:>4}")));
    line
}

/// `41: ✓ 35 ✗ 5 ! 1`.
fn results(t: &Theme, a: &Sums) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw(format!("{}:", fmt::number(a.runs)))];
    let signs = [
        ("✓", a.passed, Role::Ok),
        ("✗", a.failed, Role::Bad),
        ("!", a.interrupted, Role::Warn),
        ("–", a.not_run, Role::Dim),
    ];
    for (sign, n, role) in signs.into_iter().filter(|s| s.1 > 0) {
        spans.push(t.span(role, format!(" {sign} {n}")));
    }
    spans
}

/// `built 1h 2m, tested 1h 40m, waited 5m`, in whole minutes, or `unknown`.
fn time(t: &Theme, a: &Sums) -> Vec<Span<'static>> {
    if a.runs > 0 && a.parts_unknown >= a.runs {
        return vec![t.span(Role::Dim, fmt::UNKNOWN)];
    }
    let short = say::minutes;
    let words = format!(
        "built {}, test {}, wait {}",
        short(a.built_ms),
        short(a.tested_ms),
        short(a.waited_ms)
    );
    vec![Span::raw(words)]
}
