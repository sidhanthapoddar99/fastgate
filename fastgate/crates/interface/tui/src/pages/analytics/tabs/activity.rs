//! The Activity tab: when testing happens. A calendar of the days in view, a week to a column,
//! and the last seven days by weekday and hour. One row per weekday, which both grids mark.

use crate::cx::Cx;
use crate::fmt;
use crate::model::look::{Days, Measure};
use crate::pages::analytics::data::Data;
use crate::pages::analytics::say::{self, amount};
use crate::pages::analytics::sums::Sums;
use crate::pages::{Column, Detail, Item, Room, RowKey, Section};
use crate::theme::{Role, Theme};
use crate::widgets::label;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const NAMES: [&str; 7] = [
    "Mondays",
    "Tuesdays",
    "Wednesdays",
    "Thursdays",
    "Fridays",
    "Saturdays",
    "Sundays",
];
/// From none to the most, after the blank of a zero.
const SHADES: [&str; 4] = ["░", "▒", "▓", "█"];
/// A whole cell, coloured by its step.
const WHOLE: &str = "█";
const MISSING: &str = "·";
const NAME: u16 = 13;
/// The cells between the calendar and the hours.
const BETWEEN: usize = 4;

pub(in crate::pages::analytics) fn rows() -> u16 {
    2 + 1 + 7
}

pub(in crate::pages::analytics) fn items() -> Vec<Item> {
    (0..WEEKDAYS.len())
        .map(|at| Item {
            key: RowKey(format!("weekday:{at}")),
            group: 0,
            find: NAMES[at].to_lowercase(),
            vals: Vec::new(),
        })
        .collect()
}

/// The place in the week of a day this many days ago, and back.
fn place(cx: &Cx<'_>, age: u32) -> Option<usize> {
    cx.facts.time.weekday_place(age)
}

/// The shade of a value against the most: blank for none, missing for no numbers. With 256
/// colours or more a whole cell in one of five steps of a colour; else one of four signs.
fn shade(t: &Theme, value: Option<u64>, top: u64, style: Style) -> Span<'static> {
    let level = |steps: u64, v: u64| ((v * steps).div_ceil(top.max(1))).clamp(1, steps) as usize;
    match (value, t.steps()) {
        (None, _) => t.span(Role::Dim, MISSING),
        (Some(0), _) => Span::raw(" "),
        (Some(v), Some(steps)) => Span::styled(WHOLE, steps[level(5, v) - 1]),
        (Some(v), None) => Span::styled(SHADES[level(4, v) - 1], style),
    }
}

/// The key's run from less to more, in the same steps as the cells.
fn scale(t: &Theme, style: Style) -> Vec<Span<'static>> {
    match t.steps() {
        Some(steps) => steps.iter().map(|s| Span::styled(WHOLE, *s)).collect(),
        None => vec![Span::styled(SHADES.concat(), style)],
    }
}

pub(in crate::pages::analytics) fn graph(
    cx: &Cx<'_>,
    data: &Data,
    room: Room,
    at: Option<usize>,
) -> Option<Detail> {
    let (t, measure) = (cx.theme, cx.scope.look.measure);
    let style = t.style(Role::Accent);
    let today = place(cx, 0)?;
    let weeks = calendar(cx, data, today, measure);
    let day_top = data
        .days
        .iter()
        .filter_map(|(_, s)| s.as_ref()?.value(measure))
        .max()
        .unwrap_or(0);
    let hour_top = data
        .week
        .iter()
        .flatten()
        .filter_map(|s| s.value(measure))
        .max()
        .unwrap_or(0);
    let cell = if usize::from(room.width) >= 5 + weeks.len() * 2 + BETWEEN + 48 {
        2
    } else {
        1
    };
    let with_calendar = cx.scope.look.days != Days::Today
        && cx.scope.look.days != Days::Week
        && usize::from(room.width) >= 5 + weeks.len() * 2 + BETWEEN + 24 * cell;
    let mut lines = vec![head(t, weeks.len(), with_calendar, cell)];
    for day in 0..7 {
        let chosen = Some(day) == at;
        let name = match chosen {
            true => Span::styled(
                format!("{:<5}", WEEKDAYS[day]),
                t.style(Role::Accent).patch(t.bold()),
            ),
            false => t.span(Role::Dim, format!("{:<5}", WEEKDAYS[day])),
        };
        let mut line = Line::from(name);
        if with_calendar {
            for week in &weeks {
                let span = match week[day] {
                    Some(value) => shade(t, value, day_top, style),
                    None => Span::raw(" "),
                };
                line.push_span(Span::styled(span.content.repeat(2), span.style));
            }
            line.push_span(Span::raw(" ".repeat(BETWEEN)));
        }
        let age = (today + 7 - day) % 7;
        let held = data.oldest.is_some_and(|o| age as u32 <= o);
        let hour_now = cx.facts.time.hour().unwrap_or(23);
        for hour in 0..24u8 {
            let later = age == 0 && hour > hour_now;
            let value = data.week[day][usize::from(hour)].value(measure);
            let span = match (later, held) {
                (true, _) => Span::raw(" "),
                (false, false) => t.span(Role::Dim, MISSING),
                (false, true) => shade(t, value, hour_top, style),
            };
            line.push_span(Span::styled(span.content.repeat(cell), span.style));
        }
        lines.push(line);
    }
    lines.truncate(usize::from(room.rows));
    let what = say::name_of(measure);
    let title = match with_calendar {
        true => format!("{what} each day, and by hour in the last 7 days"),
        false => format!("{what} by hour in the last 7 days"),
    };
    let mut key = Line::from(t.span(Role::Dim, "less "));
    key.spans.extend(scale(t, style));
    key.push_span(t.span(Role::Dim, " more  · no numbers"));
    Some(Detail {
        title: Line::raw(title),
        right: key,
        lines,
        hints: Vec::new(),
    })
}

/// The weeks of the days in view, the oldest first, each with a value per weekday: `None` for a
/// day outside the view, `Some(None)` for a day without numbers.
fn calendar(
    cx: &Cx<'_>,
    data: &Data,
    today: usize,
    measure: Measure,
) -> Vec<[Option<Option<u64>>; 7]> {
    let count = data.days.len() as u32;
    let weeks = (count + 6 - today as u32).div_ceil(7).max(1) as usize;
    let mut grid = vec![[None; 7]; weeks];
    for (age, sums) in &data.days {
        let Some(day) = place(cx, *age) else { continue };
        let week = (*age as usize + 6 - today) / 7;
        if let Some(column) = grid.get_mut(weeks - 1 - week.min(weeks - 1)) {
            column[day] = Some(sums.as_ref().and_then(|s| s.value(measure)));
        }
    }
    grid
}

/// The hours over the grid: `0`, `6`, `12`, `18`.
fn head(t: &Theme, weeks: usize, with_calendar: bool, cell: usize) -> Line<'static> {
    let mut text = " ".repeat(5);
    if with_calendar {
        let words = "days by week";
        text.push_str(&format!("{words:<width$}", width = weeks * 2 + BETWEEN));
    }
    for hour in [0, 6, 12, 18] {
        text.push_str(&format!("{hour:<width$}", width = 6 * cell));
    }
    Line::from(t.span(Role::Dim, text))
}

pub(in crate::pages::analytics) fn sections(_cx: &Cx<'_>) -> Vec<Section> {
    vec![Section::new(
        Some("Each weekday".into()),
        true,
        vec![
            Column::rest("Day"),
            Column::right("In view", 9),
            Column::right("Busiest hour", 13),
            Column::right("Last 7 days", 12),
        ],
    )]
}

/// The sums of a weekday over the days in view, and over the last 7 days by hour.
fn weekday(cx: &Cx<'_>, data: &Data, day: usize) -> (Sums, Sums) {
    let mut seen = Sums::default();
    for (age, sums) in &data.days {
        if let (Some(sums), Some(place)) = (sums, place(cx, *age))
            && place == day
        {
            seen.join(sums);
        }
    }
    let mut week = Sums::default();
    for hour in &data.week[day] {
        week.join(hour);
    }
    (seen, week)
}

fn busiest(data: &Data, day: usize, measure: Measure) -> Option<(u8, u64)> {
    let hours = data.week[day].iter().enumerate();
    let best = hours
        .filter_map(|(h, s)| Some((h as u8, s.value(measure)?)))
        .max_by_key(|(_, v)| *v)?;
    (best.1 > 0).then_some(best)
}

pub(in crate::pages::analytics) fn cells(
    cx: &Cx<'_>,
    data: &Data,
    day: usize,
) -> Vec<Line<'static>> {
    let measure = cx.scope.look.measure;
    let (seen, week) = weekday(cx, data, day);
    let value = |s: &Sums| {
        s.value(measure)
            .map_or_else(|| fmt::UNKNOWN.to_owned(), |v| amount(measure, v))
    };
    let busy =
        busiest(data, day, measure).map_or_else(|| "—".to_owned(), |(h, _)| format!("{h:02}:00"));
    vec![
        Line::raw(NAMES[day]),
        Line::raw(value(&seen)),
        Line::raw(busy),
        Line::raw(value(&week)),
    ]
}

pub(in crate::pages::analytics) fn detail(
    cx: &Cx<'_>,
    data: &Data,
    day: usize,
    room: Room,
) -> Detail {
    let t = cx.theme;
    let measure = cx.scope.look.measure;
    let (seen, week) = weekday(cx, data, day);
    let mut lines = vec![
        label(t, "In view", NAME, say::measured(t, &seen, measure).spans),
        label(
            t,
            "Red runs",
            NAME,
            vec![Span::raw(format!("{} of {}", seen.red(), seen.runs))],
        ),
        label(
            t,
            "Last 7 days",
            NAME,
            say::measured(t, &week, measure).spans,
        ),
    ];
    if let Some((hour, value)) = busiest(data, day, measure) {
        let words = format!(
            "{hour:02}:00 to {:02}:00, {}",
            hour + 1,
            amount(measure, value)
        );
        lines.push(label(t, "Busiest hour", NAME, vec![Span::raw(words)]));
    }
    lines.truncate(usize::from(room.rows));
    Detail::named(
        cx,
        NAMES[day],
        cx.scope.look.days.name().to_lowercase(),
        lines,
        room,
    )
}
