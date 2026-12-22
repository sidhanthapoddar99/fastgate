//! The Runs tab: a bar per hour, day or week of what the graph counts, in parts by who started
//! the runs, by project or by result, and one row per bar with its numbers.

use crate::cx::Cx;
use crate::fmt;
use crate::model::look::{Colour, Look, Measure};
use crate::model::runs::outcome;
use crate::pages::analytics::data::Data;
use crate::pages::analytics::say::{self, amount, measured, who};
use crate::pages::analytics::sums::{Slot, Sums};
use crate::pages::analytics::timeline::{self, slot};
use crate::pages::{Column, Detail, Room, Section};
use crate::theme::{Role, Theme};
use crate::widgets::chart::{Axes, scaled};
use crate::widgets::stacks::{self, Bar, bars, cursor};
use crate::widgets::{label, told};
use fastgate_status::outcome as result;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// The column of the names in the detail.
const NAME: u16 = 12;
/// The names of the parts, with their dot.
const PART: u16 = 15;

pub(in crate::pages::analytics) fn rows(cx: &Cx<'_>) -> u16 {
    match cx.page {
        crate::cx::Width::Wide => 16,
        _ => 12,
    }
}

/// The box of bars under Summary's list: its edges, the bars and the time under them.
pub(in crate::pages::analytics) fn below_rows(cx: &Cx<'_>) -> u16 {
    match cx.page {
        crate::cx::Width::Wide => 2 + 8 + 1,
        _ => 2 + 5 + 1,
    }
}

pub(in crate::pages::analytics) fn graph(
    cx: &Cx<'_>,
    data: &Data,
    room: Room,
    at: Option<usize>,
) -> Option<Detail> {
    let (t, look) = (cx.theme, cx.scope.look);
    // The cursor's line gives way first, then the time under the bars. Without a selected bar
    // there is no cursor line.
    let (rows, marked, timed) = match (room.rows, at.is_some()) {
        (0..=1, _) => return None,
        (2, _) => (2, false, false),
        (3, _) => (2, false, true),
        (n, false) => (n - 1, false, true),
        (n, true) => (n - 2, true, true),
    };
    let (cells, spacing) = timeline::spacing(data, room.width);
    let top = data.top(look.measure);
    data.bar_rows.set(rows);
    let columns: Vec<Bar> = data
        .slots
        .iter()
        .map(|s| s.held.then(|| styled(parts(cx, data, s, look))))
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
        right: key(cx, data, look),
        lines,
        hints: Vec::new(),
    })
}

/// One part of a bar: its name, as the key and the detail say it, its value and its colour.
struct Part {
    name: String,
    value: f64,
    style: Style,
}

fn styled(parts: Vec<Part>) -> Vec<(f64, Style)> {
    parts.into_iter().map(|p| (p.value, p.style)).collect()
}

/// The parts of one bar, in the same order in every bar.
fn parts(cx: &Cx<'_>, data: &Data, s: &Slot, look: Look) -> Vec<Part> {
    let t = cx.theme;
    let of = |sums: &Sums| sums.value(look.measure).unwrap_or(0) as f64;
    let part = |name: String, value: f64, style: Style| Part { name, value, style };
    match (look.colour, look.measure) {
        (Colour::Starter, _) => data
            .starters
            .iter()
            .filter_map(|st| {
                let sums = s.starters.get(&st.name)?;
                Some(part(
                    say::name(&st.name),
                    of(sums),
                    say::colour(t, &st.name),
                ))
            })
            .collect(),
        (Colour::Project, _) => s
            .projects
            .iter()
            .map(|(p, sums)| part(cx.facts.names.project(p), of(sums), t.project(p)))
            .collect(),
        (Colour::Result, Measure::Runs) => by_result(&s.all)
            .map(|((_, word, role), n)| part(word.into(), n as f64, t.style(role)))
            .into(),
        (Colour::Result, _) => vec![part("all".into(), of(&s.all), t.style(Role::Measure))],
    }
}

/// How many runs ended each way, in the order the bars stack them, each with its sign, word and
/// colour.
fn by_result(a: &Sums) -> [((&'static str, &'static str, Role), u64); 4] {
    [
        (result::PASSED, a.passed),
        (result::FAILED, a.failed),
        (result::INTERRUPTED, a.interrupted),
        (result::NOT_RUN, a.not_run),
    ]
    .map(|(word, n)| (outcome(word), n))
}

/// The key on the edge: every part drawn in any bar of the range, in the bars' order, or the sign
/// of every result met in it.
fn key(cx: &Cx<'_>, data: &Data, look: Look) -> Line<'static> {
    let t = cx.theme;
    if look.colour == Colour::Result {
        let met = by_result(&data.now).into_iter().filter(|r| r.1 > 0);
        let named: Vec<[Span<'_>; 1]> = met
            .map(|((sign, word, role), _)| [t.span(role, format!("{sign} {word}"))])
            .collect();
        // One space, so all four fit beside the title of a day or a week in the smallest window.
        return Line::from(named.join(&Span::raw(" ")));
    }
    let mut named: Vec<(String, Style)> = Vec::new();
    let held = data.slots.iter().filter(|s| s.held);
    for p in held
        .flat_map(|s| parts(cx, data, s, look))
        .filter(|p| p.value > 0.0)
    {
        if !named.iter().any(|(name, _)| *name == p.name) {
            named.push((p.name, p.style));
        }
    }
    if look.colour == Colour::Project {
        named.sort_by(|a, b| a.0.cmp(&b.0));
    }
    let mut line = Line::default();
    for (name, dot) in named {
        if !line.spans.is_empty() {
            line.push_span(Span::raw("  "));
        }
        line.push_span(Span::styled("● ", dot));
        line.push_span(t.span(Role::Dim, name));
    }
    line
}

/// The parts of this bar that have a value but no half cell at the graph's height, such as
/// `CI 11`, or nothing.
fn undrawn(cx: &Cx<'_>, data: &Data, s: &Slot) -> Option<String> {
    let look = cx.scope.look;
    let rows = data.bar_rows.get();
    if rows == 0 {
        return None;
    }
    let parts = parts(cx, data, s, look);
    let values: Vec<f64> = parts.iter().map(|p| p.value).collect();
    let halves = stacks::height(&values, data.top(look.measure) as f64, rows);
    let given = stacks::shares(&values, halves);
    let small: Vec<String> = parts
        .iter()
        .zip(given)
        .filter(|(p, n)| p.value > 0.0 && *n == 0)
        .map(|(p, _)| format!("{} {}", p.name, amount(look.measure, p.value as u64)))
        .collect();
    (!small.is_empty()).then(|| small.join(", "))
}

pub(in crate::pages::analytics) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let columns = match crate::pages::analytics::few(cx) {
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

pub(in crate::pages::analytics) fn cells(
    cx: &Cx<'_>,
    data: &Data,
    at: usize,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Some(s) = slot(data, at) else {
        return Vec::new();
    };
    let when = Line::raw(say::slot(cx, s.span));
    if !s.held {
        return vec![when, crate::pages::analytics::say::missing(t)];
    }
    let a = &s.all;
    let red = match a.red() {
        0 => Line::from(t.span(Role::Dim, "0")),
        n => Line::from(t.span(Role::Bad, format!("✗{n}"))),
    };
    let mut cells = vec![when, Line::raw(fmt::number(a.runs)), red];
    if !crate::pages::analytics::few(cx) {
        cells.push(measured_cell(t, a, Measure::Tests));
    }
    cells.push(Line::raw(fmt::took(a.whole_ms)));
    if !crate::pages::analytics::few(cx) {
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

pub(in crate::pages::analytics) fn detail(
    cx: &Cx<'_>,
    data: &Data,
    at: usize,
    room: Room,
) -> Detail {
    let t = cx.theme;
    let Some(s) = slot(data, at) else {
        return Detail::default();
    };
    let title = say::slot(cx, s.span);
    if !s.held {
        let line = Line::from(t.span(Role::Dim, "The store has no numbers this far back."));
        return Detail::named(cx, &title, "", vec![line], room);
    }
    let a = &s.all;
    let mut lines = vec![
        label(t, "Runs", NAME, results(t, a)),
        label(t, "Tests run", NAME, measured(t, a, Measure::Tests).spans),
        label(t, "Time", NAME, vec![Span::raw(fmt::took(a.whole_ms))]),
    ];
    lines.extend(time(t, a, room.width));
    lines.extend([
        label(t, "Processor", NAME, measured(t, a, Measure::Cpu).spans),
        label(t, "Saved", NAME, vec![Span::raw(fmt::took(a.saved_ms))]),
    ]);
    if let Some(small) = undrawn(cx, data, s) {
        let text = format!("{small}: too small to draw at this height");
        lines.extend(told(t, "Not drawn", &text, room.width, NAME));
    }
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
            let named = crate::widgets::dotted(Some(t.project(name)), cx.facts.names.project(name));
            lines.push(part_line(
                t,
                (named, t.project(name)),
                sums,
                (measure, whole, bar),
            ));
        }
    }
    lines.truncate(usize::from(room.rows));
    let runs = format!("{} runs", fmt::number(a.runs));
    Detail::named(cx, &title, runs, lines, room)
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

/// `41: ✓ 35 ✗ 5 – 1`.
fn results(t: &Theme, a: &Sums) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw(format!("{}:", fmt::number(a.runs)))];
    for ((sign, _, role), n) in by_result(a).into_iter().filter(|r| r.1 > 0) {
        spans.push(t.span(role, format!(" {sign} {n}")));
    }
    spans
}

/// `built 1h 2m, test 1h 40m, wait 5m`, in whole minutes and wrapped at its words, or `unknown`.
fn time(t: &Theme, a: &Sums, width: u16) -> Vec<Line<'static>> {
    if a.runs > 0 && a.parts_unknown >= a.runs {
        return vec![label(
            t,
            "Parts",
            NAME,
            vec![t.span(Role::Dim, fmt::UNKNOWN)],
        )];
    }
    let short = say::minutes;
    let words = format!(
        "built {}, test {}, wait {}",
        short(a.built_ms),
        short(a.tested_ms),
        short(a.waited_ms)
    );
    told(t, "Parts", &words, width, NAME)
}
