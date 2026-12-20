//! The Agents tab: one small line per starter of what the graph counts over time, and per row the
//! habits side by side: runs a session, the time between two runs, red runs and the runs from a
//! red one to the next green one.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::analytics::data::{Data, Starter};
use crate::pages::analytics::say::{self, amount, share_bar, who};
use crate::pages::analytics::sums::Sums;
use crate::pages::analytics::timeline;
use crate::pages::{Column, Detail, Room, Section};
use crate::theme::Role;
use crate::widgets::label;
use ratatui::text::{Line, Span};

/// The column of the names at the left of each line.
pub(in crate::pages::analytics) const NAMES: u16 = 14;
const NAME: u16 = 14;
/// Lines in the box at most.
const MOST: usize = 8;
const EIGHTHS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

pub(in crate::pages::analytics) fn rows(data: &Data) -> u16 {
    // A strip each with a blank line between two, and the time under them.
    let strips = u16::try_from(data.starters.len().clamp(1, MOST)).unwrap_or(1);
    2 + 1 + 2 * strips - 1
}

pub(in crate::pages::analytics) fn graph(
    cx: &Cx<'_>,
    data: &Data,
    room: Room,
    at: Option<usize>,
) -> Option<Detail> {
    let (t, measure) = (cx.theme, cx.scope.look.measure);
    if room.rows < 2 {
        return None;
    }
    let (cells, spacing) = timeline::spacing(data, room.width.saturating_sub(NAMES));
    let mut lines = Vec::new();
    // Each strip after the first takes a blank line above it too, and the time takes the last.
    let fit = usize::from(room.rows) / 2;
    for (i, s) in data.starters.iter().take(fit.min(MOST)).enumerate() {
        if i > 0 {
            lines.push(Line::default());
        }
        let values: Vec<Option<u64>> = data
            .slots
            .iter()
            .map(|slot| {
                slot.held.then(|| {
                    slot.starters
                        .get(&s.name)
                        .and_then(|x| x.value(measure))
                        .unwrap_or(0)
                })
            })
            .collect();
        let top = values.iter().flatten().max().copied().unwrap_or(0).max(1);
        let style = say::colour(t, &s.name);
        let mut name = crate::widgets::filled(who(t, &s.name), NAMES, crate::pages::Side::Left);
        // The selected row's line stands out in bold, so it shows without colour too.
        if Some(i) == at {
            name = name.patch_style(t.bold());
        }
        let mut line = name;
        for v in &values {
            let glyph = match v {
                None => t.span(Role::Dim, "·"),
                Some(0) => Span::styled(" ", style),
                // The largest is a step under a whole cell, so strips never touch.
                Some(v) => Span::styled(EIGHTHS[((v * 7).div_ceil(top) - 1) as usize], style),
            };
            line.push_span(Span::styled(
                glyph.content.repeat(usize::from(spacing.each)),
                glyph.style,
            ));
            line.push_span(Span::raw(" ".repeat(usize::from(spacing.gap))));
        }
        let short = usize::from(NAMES + cells).saturating_sub(line.width());
        line.push_span(Span::raw(" ".repeat(short)));
        let most = format!("most {}", amount(measure, top));
        line.push_span(t.span(
            Role::Dim,
            format!(
                " {most:>width$}",
                width = usize::from(crate::pages::analytics::data::GUTTER) - 1
            ),
        ));
        lines.push(line);
    }
    let mut axis = Line::raw(" ".repeat(usize::from(NAMES)));
    axis.spans.extend(timeline::axis(cx, t, data, cells).spans);
    lines.push(axis);
    let title = format!(
        "{} {} by each, on its own scale",
        say::name_of(measure),
        timeline::each(data)
    );
    Some(Detail::titled(cx, title, "", lines))
}

pub(in crate::pages::analytics) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let mut columns = vec![Column::left("Who", NAME), Column::right("Runs", 6)];
    if !crate::pages::analytics::few(cx) {
        columns.push(Column::right("Sessions", 9));
        columns.push(Column::right("A session", 10));
        columns.push(Column::right("Between", 9));
    }
    columns.push(Column::right("Red", 5));
    columns.push(Column::right("To green", 9));
    vec![Section::new(Some("Each one".into()), true, columns)]
}

fn dash(cx: &Cx<'_>) -> Line<'static> {
    Line::from(cx.theme.span(Role::Dim, "—"))
}

pub(in crate::pages::analytics) fn cells(cx: &Cx<'_>, s: &Starter) -> Vec<Line<'static>> {
    let t = cx.theme;
    let h = s.habits.as_ref();
    let mut cells = vec![who(t, &s.name), Line::raw(fmt::number(s.sums.runs))];
    if !crate::pages::analytics::few(cx) {
        let sessions = h.and_then(|h| h.sessions).filter(|n| *n > 0);
        cells.push(sessions.map_or_else(|| dash(cx), |n| Line::raw(fmt::number(n))));
        let each = h
            .zip(sessions)
            .map(|(h, n)| h.runs_in_sessions as f64 / n as f64);
        cells.push(each.map_or_else(|| dash(cx), |e| Line::raw(format!("{e:.1}"))));
        cells.push(
            h.and_then(|h| h.gap_ms)
                .map_or_else(|| dash(cx), |g| Line::raw(format!("~{}", fmt::took(g)))),
        );
    }
    cells.push(Line::raw(say::share(s.sums.red(), s.sums.runs)));
    cells.push(
        h.and_then(|h| h.to_green)
            .map_or_else(|| dash(cx), |g| Line::raw(format!("{g:.1}"))),
    );
    cells
}

pub(in crate::pages::analytics) fn detail(
    cx: &Cx<'_>,
    data: &Data,
    s: &Starter,
    room: Room,
) -> Detail {
    let t = cx.theme;
    let bar = usize::from(room.width.saturating_sub(NAME + 18)).clamp(4, 24);
    let style = say::colour(t, &s.name);
    let most =
        |f: &dyn Fn(&Starter) -> Option<u64>| data.starters.iter().filter_map(f).max().unwrap_or(0);
    let row = |name: &str, value: Option<u64>, top: u64, text: String| {
        let mut spans = share_bar(t, (value.unwrap_or(0), top), bar, style);
        spans.push(Span::raw(format!("  {text}")));
        label(t, name, NAME, spans)
    };
    let h = s.habits.as_ref();
    let each = |st: &Starter| {
        let h = st.habits.as_ref()?;
        let n = h.sessions.filter(|n| *n > 0)?;
        Some(h.runs_in_sessions * 10 / n)
    };
    let gap = |st: &Starter| st.habits.as_ref()?.gap_ms;
    let green = |st: &Starter| Some((st.habits.as_ref()?.to_green? * 10.0) as u64);
    let unknown = || fmt::UNKNOWN.to_owned();
    let mut lines = vec![
        row(
            "Runs",
            Some(s.sums.runs),
            most(&|st| Some(st.sums.runs)),
            fmt::number(s.sums.runs),
        ),
        row(
            "A session",
            each(s),
            most(&each),
            each(s).map_or_else(unknown, |e| format!("{:.1} runs", e as f64 / 10.0)),
        ),
        row(
            "Between runs",
            gap(s),
            most(&gap),
            gap(s).map_or_else(unknown, |g| format!("about {}", fmt::took(g))),
        ),
        row("Red", Some(s.sums.red()), s.sums.runs, red(&s.sums)),
        row(
            "Red to green",
            green(s),
            most(&green),
            h.and_then(|h| h.to_green)
                .map_or_else(unknown, |g| format!("{g:.1} runs")),
        ),
    ];
    if let Some(sentence) = crate::pages::analytics::tabs::summary::insight(data, s) {
        lines.push(Line::default());
        lines.extend(crate::widgets::wrapped(
            t,
            Role::Text,
            &sentence,
            room.width,
        ));
    }
    lines.extend(crate::widgets::wrapped(
        t,
        Role::Dim,
        "Each bar is against the most of any starter.",
        room.width,
    ));
    lines.truncate(usize::from(room.rows));
    Detail::named(
        cx,
        &say::name(&s.name),
        cx.scope.look.days.name().to_lowercase(),
        lines,
        room,
    )
}

fn red(a: &Sums) -> String {
    format!("{} of {}", a.red(), fmt::number(a.runs))
}
