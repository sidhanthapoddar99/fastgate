//! The Machine tab: how many threads runs kept busy over time against the machine's, and the
//! memory runs reserved against what they used at their peak, with where runs waited for memory.
//! Peaks of runs at the same time are never added up, so memory is an "at most".

use crate::cx::Cx;
use crate::fmt;
use crate::pages::activity::data::Data;
use crate::pages::activity::say::{self, hours};
use crate::pages::activity::sums::{Slot, Sums};
use crate::pages::activity::timeline::{self, slot};
use crate::pages::{Column, Detail, Drawn, Room, Section};
use crate::theme::{Role, Theme};
use crate::widgets::chart::{Axes, Layers, Stack, area, scaled};
use crate::widgets::label;
use ratatui::text::{Line, Span};

const NAME: u16 = 14;
/// The column of the names at the left of each area.
pub(in crate::pages::activity) const NAMES: u16 = 12;

pub(in crate::pages::activity) fn rows(cx: &Cx<'_>) -> u16 {
    match cx.page {
        crate::cx::Width::Wide => 2 + 2 * 5 + 1 + 2,
        _ => 2 + 2 * 4 + 1 + 2,
    }
}

/// Threads busy on average over the slot: its processor time over its length. `None` with no
/// run whose processor time is known.
fn busy(s: &Slot) -> Option<f64> {
    let a = &s.all;
    let measured = a.runs.saturating_sub(a.cpu_unknown) > 0;
    (s.held && (measured || a.runs == 0))
        .then(|| a.cpu_ms as f64 / (f64::from(s.span.hours()) * 3_600_000.0))
}

/// The memory of a slot: at most what one run reserved, with at most what one used under it.
fn memory(s: &Slot) -> Option<Stack> {
    let a = &s.all;
    if !s.held {
        return None;
    }
    if a.runs == 0 {
        return Some(Stack {
            all: 0.0,
            part: 0.0,
        });
    }
    let (reserved, peak) = (a.reserved_most, a.peak_most);
    let all = reserved.or(peak)? as f64;
    Some(Stack {
        all: all.max(peak.unwrap_or(0) as f64),
        part: peak.unwrap_or(0) as f64,
    })
}

pub(in crate::pages::activity) fn graph(
    cx: &Cx<'_>,
    data: &Data,
    room: Room,
    at: Option<usize>,
) -> Option<Detail> {
    let t = cx.theme;
    // Two areas of the same height with a blank line between, so they read as two shapes.
    let each = room
        .rows
        .checked_sub(4)
        .map(|r| r / 2)
        .filter(|r| *r >= 2)?;
    let (cells, spacing) = timeline::spacing(data, room.width.saturating_sub(NAMES));
    let wide = |v: Vec<Option<Stack>>| -> Vec<Option<Stack>> {
        let step = usize::from(spacing.each + spacing.gap);
        v.into_iter()
            .flat_map(|c| std::iter::repeat_n(c, step))
            .collect()
    };
    // Each area has its own scale up to its largest value, because a day's average is small
    // against the whole machine; the scale says the machine's own size.
    let busiest = data.slots.iter().filter_map(busy).fold(0.0, f64::max);
    let threads = nice(busiest);
    let busy = wide(
        data.slots
            .iter()
            .map(|s| busy(s).map(|b| Stack { all: b, part: b }))
            .collect(),
    );
    let memory = wide(data.slots.iter().map(memory).collect());
    let largest = data
        .slots
        .iter()
        .filter_map(|s| s.all.reserved_most.max(s.all.peak_most))
        .max();
    let total = nice_bytes(largest.unwrap_or(1).max(1));
    let layers = Layers {
        part: t.own(),
        rest: t.style(Role::Measure),
    };
    let named = |name: &str, note: String, mut axes: Axes| {
        axes.names = vec![
            Line::from(Span::styled(name.to_owned(), t.bold())),
            Line::from(t.span(Role::Dim, note)),
        ];
        axes.names_width = NAMES;
        axes
    };
    let of = data
        .threads
        .map_or_else(String::new, |n| format!(" of {n}"));
    let threads_axes = Axes::scale(format!("{threads}"), format!("{}", threads / 2.0));
    let of = of.trim().to_owned();
    let of = if of.is_empty() { "busy".to_owned() } else { of };
    let mut lines = scaled(
        t,
        timeline::padded(area(t, &busy, threads, each, &layers), cells),
        &named("Threads", of, threads_axes),
    );
    let memory_axes = Axes::scale(fmt::gib(total), fmt::gib(total / 2));
    let of = data.memory.map_or_else(
        || "at most".to_owned(),
        |all| format!("of {}", fmt::gib(all)),
    );
    let notes = named("Memory", of, memory_axes);
    lines.push(Line::default());
    lines.extend(scaled(
        t,
        timeline::padded(area(t, &memory, total as f64, each, &layers), cells),
        &notes,
    ));
    lines.push(marks(t, data, spacing, at));
    let mut axis = Line::raw(" ".repeat(usize::from(NAMES)));
    axis.spans.extend(timeline::axis(cx, t, data, cells).spans);
    lines.push(axis);
    let key = Line::from(vec![
        Span::styled("█ ", t.own()),
        t.span(Role::Dim, "used  "),
        t.span(Role::Measure, "█ "),
        t.span(Role::Dim, "reserved, not used  "),
        t.span(Role::Warn, "! "),
        t.span(Role::Dim, "waited for memory"),
    ]);
    Some(Detail {
        title: Line::raw(format!(
            "The machine, {}",
            timeline::each(data)
                .replacen("an ", "each ", 1)
                .replacen("a ", "each ", 1)
        )),
        right: key,
        lines,
        hints: Vec::new(),
        ..Detail::default()
    })
}

/// A round number at or above `v`, for the top of a scale: 1, 2, 4, 5, 8 or 10 times a power of 10.
fn nice(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let power = 10f64.powf(v.log10().floor());
    let step = [1.0, 2.0, 4.0, 5.0, 8.0, 10.0]
        .into_iter()
        .find(|s| s * power >= v)
        .unwrap_or(10.0);
    step * power
}

/// A whole number of GiB at or above `bytes`, round enough to halve.
fn nice_bytes(bytes: u64) -> u64 {
    const GIB: u64 = 1 << 30;
    let gib = bytes.div_ceil(GIB).max(1);
    (gib + gib % 2) * GIB
}

/// Under the areas: `!` where runs waited for memory, and the mark of the selected slot.
fn marks(
    t: &Theme,
    data: &Data,
    spacing: crate::widgets::stacks::Spacing,
    at: Option<usize>,
) -> Line<'static> {
    let mut line = Line::raw(" ".repeat(usize::from(NAMES)));
    let chosen = timeline::cursor(data, at);
    for (i, s) in data.slots.iter().enumerate() {
        let lead = usize::from(spacing.each + spacing.gap);
        let sign = match (Some(i) == chosen, s.all.waited_memory > 0) {
            (true, _) => t.span(Role::Accent, "▲"),
            (false, true) => t.span(Role::Warn, "!"),
            (false, false) => Span::raw(" "),
        };
        line.push_span(sign);
        line.push_span(Span::raw(" ".repeat(lead.saturating_sub(1))));
    }
    line
}

pub(in crate::pages::activity) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let mut columns = vec![
        Column::rest("When"),
        Column::right("Threads", 8),
        Column::right("Used at most", 13),
    ];
    if !crate::pages::activity::few(cx) {
        columns.insert(2, Column::right("In runs", 8));
        columns.push(Column::right("Reserved", 10));
    }
    columns.push(Column::right("Waited", 7));
    vec![Section::new(Some("Each one".into()), true, columns)]
}

fn gib(t: &Theme, v: Option<u64>) -> Line<'static> {
    v.map_or_else(
        || Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
        |v| Line::raw(fmt::gib(v)),
    )
}

fn threads_text(v: Option<f64>) -> String {
    v.map_or_else(|| fmt::UNKNOWN.to_owned(), |v| format!("{v:.1}"))
}

pub(in crate::pages::activity) fn cells(
    cx: &Cx<'_>,
    data: &Data,
    at: usize,
    drawn: Drawn<'_>,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Some(s) = slot(data, at) else {
        return Vec::new();
    };
    let when = Line::raw(say::slot(cx, s.span));
    if !s.held {
        return vec![when, crate::pages::activity::say::missing(t)];
    }
    let a = &s.all;
    drawn.row(|name, _| match name {
        "When" => when.clone(),
        "Threads" => Line::raw(threads_text(busy(s))),
        "In runs" => Line::raw(threads_text(a.cores())),
        "Used at most" => gib(t, a.peak_most),
        "Reserved" => gib(t, a.reserved_most),
        _ => match a.waited_memory {
            0 => Line::from(t.span(Role::Dim, "0")),
            n => Line::from(t.span(Role::Warn, format!("! {n}"))),
        },
    })
}

/// Whether memory is short, reserved and not used, or fine.
pub(in crate::pages::activity) fn verdict(a: &Sums) -> Option<(Role, String)> {
    if a.waited_memory > 0 {
        let runs = fmt::count(a.waited_memory, "run", "runs");
        return Some((Role::Warn, format!("Short: {runs} waited for memory.")));
    }
    let (reserved, peak) = (a.reserved_most?, a.peak_most?);
    Some(match reserved > peak.saturating_mul(2) {
        true => (
            Role::Warn,
            format!(
                "More reserved than used: at most {} reserved, at most {} used.",
                fmt::gib(reserved),
                fmt::gib(peak)
            ),
        ),
        false => (
            Role::Ok,
            "Fine: runs used most of what they reserved, and none waited.".into(),
        ),
    })
}

pub(in crate::pages::activity) fn detail(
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
    let a = &s.all;
    if !s.held {
        let line = Line::from(t.span(Role::Dim, "The store has no numbers this far back."));
        return Detail::named(cx, &title, "", vec![line], room);
    }
    let of = |n: Option<u32>| n.map_or_else(String::new, |n| format!(" of {n}"));
    let mut lines = vec![
        label(
            t,
            "Threads busy",
            NAME,
            vec![Span::raw(format!(
                "{}{} on average",
                threads_text(busy(s)),
                of(data.threads)
            ))],
        ),
        label(
            t,
            "While running",
            NAME,
            vec![Span::raw(threads_text(a.cores()))],
        ),
        label(t, "Processor", NAME, vec![Span::raw(hours(a.cpu_ms))]),
        label(
            t,
            "Reserved",
            NAME,
            vec![Span::raw(a.reserved_most.map_or_else(
                || fmt::UNKNOWN.to_owned(),
                |v| format!("at most {}", fmt::gib(v)),
            ))],
        ),
        label(
            t,
            "Used",
            NAME,
            vec![Span::raw(a.peak_most.map_or_else(
                || fmt::UNKNOWN.to_owned(),
                |v| format!("at most {}", fmt::gib(v)),
            ))],
        ),
        label(
            t,
            "Waited",
            NAME,
            vec![Span::raw(format!(
                "{} for memory",
                fmt::count(a.waited_memory, "run", "runs")
            ))],
        ),
    ];
    if let Some((role, words)) = verdict(a) {
        lines.push(Line::default());
        lines.extend(crate::widgets::wrapped(t, role, &words, room.width));
    }
    let unknown = a.reserved_unknown.max(a.peak_unknown);
    if unknown > 0 {
        lines.push(Line::from(t.span(
            Role::Dim,
            format!(
                "{} kept no memory numbers.",
                fmt::count(unknown, "run", "runs")
            ),
        )));
    }
    lines.truncate(usize::from(room.rows));
    let runs = format!("{} runs", fmt::number(a.runs));
    Detail::named(cx, &title, runs, lines, room)
}
