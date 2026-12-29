//! The Summary tab: one row per starter with its share of the runs, what stands out in one
//! sentence for each, and in the detail the starter's habits.

use crate::cx::Cx;
use crate::fmt;
use crate::model::look::Measure;
use crate::pages::activity::data::{Data, Starter};
use crate::pages::activity::say::{self, hours, share, share_bar, who};
use crate::pages::{Column, Detail, Drawn, Item, Room, RowKey, Section, Sort, Val};
use crate::theme::Role;
use crate::widgets::{dash, label, wrapped};
use ratatui::text::{Line, Span};

const NAME: u16 = 14;
/// Fewer runs than this carry no sentence.
const ENOUGH: u64 = 5;
/// The most sentences the box holds.
const MOST: usize = 6;

pub(in crate::pages::activity) const SORTS: &[Sort] = &[
    Sort::down("Runs"),
    Sort::down("Tests run"),
    Sort::down("Time"),
    Sort::down("Red"),
    Sort::up("Who"),
];

pub(in crate::pages::activity) fn items(data: &Data) -> Vec<Item> {
    data.starters
        .iter()
        .map(|s| Item {
            key: RowKey(format!("starter:{}", s.name)),
            group: 0,
            find: say::name(&s.name).to_lowercase(),
            vals: vec![
                Val::Num(s.sums.runs),
                s.sums.value(Measure::Tests).map_or(Val::Missing, Val::Num),
                Val::Num(s.sums.whole_ms),
                Val::Num(s.sums.red()),
                Val::Text(say::name(&s.name).to_lowercase()),
            ],
        })
        .collect()
}

pub(in crate::pages::activity) fn sections(cx: &Cx<'_>) -> Vec<Section> {
    let mut columns = vec![
        Column::left("Who", NAME),
        Column::right("Runs", 6),
        Column::left("Share", 16),
    ];
    if !crate::pages::activity::few(cx) {
        columns.push(Column::right("Tests run", 10));
        columns.push(Column::right("Time", 9));
    }
    columns.push(Column::right("Red", 5));
    if !crate::pages::activity::few(cx) {
        columns.push(Column::right("Sessions", 9));
    }
    vec![Section::new(Some("Who runs tests".into()), true, columns)]
}

pub(in crate::pages::activity) fn cells(
    cx: &Cx<'_>,
    data: &Data,
    s: &Starter,
    drawn: Drawn<'_>,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let a = &s.sums;
    drawn.row(|name, width| match name {
        "Who" => who(t, &s.name),
        "Runs" => Line::raw(fmt::number(a.runs)),
        "Share" => {
            let bar = usize::from(width).saturating_sub(5);
            let mut spans = share_bar(t, (a.runs, data.now.runs), bar, say::colour(t, &s.name));
            spans.push(t.span(Role::Dim, format!(" {:>4}", share(a.runs, data.now.runs))));
            Line::from(spans)
        }
        "Tests run" => a.value(Measure::Tests).map_or_else(
            || Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
            |n| Line::raw(fmt::number(n)),
        ),
        "Time" => Line::raw(fmt::took(a.whole_ms)),
        "Red" => match a.red() {
            0 => Line::from(t.span(Role::Dim, "0")),
            n => Line::from(t.span(Role::Bad, format!("✗{n}"))),
        },
        _ => {
            let sessions = s.habits.as_ref().and_then(|h| h.sessions);
            sessions.map_or_else(|| dash(t).into(), |n| Line::raw(fmt::number(n)))
        }
    })
}

pub(in crate::pages::activity) fn detail(
    cx: &Cx<'_>,
    data: &Data,
    s: &Starter,
    room: Room,
) -> Detail {
    let t = cx.theme;
    let a = &s.sums;
    let mut lines = vec![
        label(
            t,
            "Runs",
            NAME,
            vec![Span::raw(format!(
                "{}, {} of all",
                fmt::number(a.runs),
                share(a.runs, data.now.runs)
            ))],
        ),
        label(
            t,
            "Red runs",
            NAME,
            vec![Span::raw(format!("{} of {}", a.red(), a.runs))],
        ),
        label(
            t,
            "Tests run",
            NAME,
            say::measured(t, a, Measure::Tests).spans,
        ),
        label(t, "Time", NAME, vec![Span::raw(fmt::took(a.whole_ms))]),
        label(t, "Processor", NAME, vec![Span::raw(hours(a.cpu_ms))]),
    ];
    lines.extend(habits(cx, s));
    if let Some(sentence) = insight(data, s) {
        lines.push(Line::default());
        lines.extend(wrapped(t, Role::Text, &sentence, room.width));
    }
    lines.truncate(usize::from(room.rows));
    Detail::named(
        cx,
        &say::name(&s.name),
        cx.scope.look.days.name().to_lowercase(),
        lines,
        room,
    )
}

/// The habits of a starter. The store counts them over every project.
fn habits(cx: &Cx<'_>, s: &Starter) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Some(h) = &s.habits else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if let Some(sessions) = h.sessions.filter(|n| *n > 0) {
        let each = h.runs_in_sessions as f64 / sessions as f64;
        lines.push(label(
            t,
            "Sessions",
            NAME,
            vec![Span::raw(format!("{sessions}, {each:.1} runs in each"))],
        ));
    }
    if let Some(gap) = h.gap_ms {
        lines.push(label(
            t,
            "Between runs",
            NAME,
            vec![Span::raw(format!("usually {}", fmt::took(gap)))],
        ));
    }
    if let Some(green) = h.to_green {
        lines.push(label(
            t,
            "Red to green",
            NAME,
            vec![Span::raw(format!("{green:.1} runs"))],
        ));
    }
    let times = |n: u64| fmt::count(n, "time", "times");
    lines.push(label(
        t,
        "Ran all",
        NAME,
        vec![Span::raw(times(h.everything))],
    ));
    lines.push(label(
        t,
        "No cache",
        NAME,
        vec![Span::raw(times(h.no_cache))],
    ));
    lines.push(label(
        t,
        "Same again",
        NAME,
        vec![Span::raw(times(h.same_again))],
    ));
    if cx.scope.project().is_some() {
        lines.push(Line::from(t.span(Role::Dim, "Habits count every project.")));
    }
    lines
}

/// One sentence of what stands out of a starter, when its runs carry one.
pub(in crate::pages::activity) fn insight(data: &Data, s: &Starter) -> Option<String> {
    let a = &s.sums;
    let name = say::name(&s.name);
    if a.runs < ENOUGH {
        return None;
    }
    if a.red() * 10 >= a.runs * 3 {
        let tenths = (a.red() * 10 + a.runs / 2) / a.runs;
        return Some(format!("{tenths} of 10 runs by {name} are red."));
    }
    let h = s.habits.as_ref()?;
    if h.everything * 4 >= h.runs && h.everything > 0 {
        return Some(format!(
            "{name} runs everything in {} of {} runs, not only what changed.",
            h.everything, h.runs
        ));
    }
    if h.same_again * 5 >= h.runs && h.same_again > 0 {
        return Some(format!(
            "{name} ran {} times again with nothing changed.",
            h.same_again
        ));
    }
    let first = data.starters.first()?;
    let pace = |st: &Starter| {
        let h = st.habits.as_ref()?;
        let sessions = h.sessions.filter(|n| *n > 0)?;
        Some(h.runs_in_sessions as f64 / sessions as f64)
    };
    if first.name != s.name
        && let (Some(mine), Some(theirs)) = (pace(s), pace(first))
        && mine > 0.0
    {
        let other = say::name(&first.name);
        return Some(match theirs / mine {
            r if r >= 1.5 => format!("{other} runs {r:.1} times as often a session as {name}."),
            r if r <= 0.67 => format!(
                "{name} runs {:.1} times as many a session as {other}.",
                1.0 / r
            ),
            _ => format!("{name} runs about as often a session as {other}."),
        });
    }
    h.gap_ms.map(|gap| {
        format!(
            "{name} runs fastgate about every {} in a session.",
            fmt::took(gap)
        )
    })
}

/// Without a finding the box has nothing to say that is worth the rows of a short window.
pub(in crate::pages::activity) fn graph_rows(cx: &Cx<'_>, data: &Data) -> u16 {
    let mut found = found(cx, data, cx.wide);
    match (cx.short, found.is_empty()) {
        (true, true) => return 0,
        (true, false) => found.truncate(1),
        (false, _) => found.push(aside(cx, data, cx.wide)),
    }
    let lines: usize = found.iter().map(Vec::len).sum();
    2 + u16::try_from(lines).unwrap_or(u16::MAX)
}

/// The box of what stands out, over the list: the findings that fit whole, then since when there
/// are numbers.
pub(in crate::pages::activity) fn graph(cx: &Cx<'_>, data: &Data, room: Room) -> Option<Detail> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut parts = found(cx, data, room.width);
    parts.push(aside(cx, data, room.width));
    for part in parts {
        if !lines.is_empty() && lines.len() + part.len() > usize::from(room.rows) {
            break;
        }
        lines.extend(part);
    }
    lines.truncate(usize::from(room.rows));
    // What a starter does is counted over every project, also where one is open.
    let title = match cx.scope.project() {
        Some(_) => "What stands out in every project",
        None => "What stands out",
    };
    Some(Detail::titled(cx, title, "", lines))
}

/// A sentence for each starter that carries one, wrapped at words in `width`.
fn found(cx: &Cx<'_>, data: &Data, width: u16) -> Vec<Vec<Line<'static>>> {
    let t = cx.theme;
    let say = |(s, sentence): (&Starter, String)| {
        let lines = wrapped(t, Role::Text, &sentence, width.saturating_sub(2));
        let led = |(at, mut line): (usize, Line<'static>)| {
            let lead = match at {
                0 => Span::styled("● ", say::colour(t, &s.name)),
                _ => Span::raw("  "),
            };
            line.spans.insert(0, lead);
            line
        };
        lines.into_iter().enumerate().map(led).collect()
    };
    let carry = data.starters.iter();
    let carry = carry.filter_map(|s| Some((s, insight(data, s)?)));
    carry.take(MOST).map(say).collect()
}

/// Since when there are numbers, and that they are too few when no starter carries a sentence.
fn aside(cx: &Cx<'_>, data: &Data, width: u16) -> Vec<Line<'static>> {
    let few = "Too few runs yet to say more than the numbers do.";
    let none = !data.starters.iter().any(|s| insight(data, s).is_some());
    let mut lines = Vec::new();
    if none {
        lines.extend(wrapped(cx.theme, Role::Dim, few, width));
    }
    lines.extend(wrapped(cx.theme, Role::Dim, &since(cx, data), width));
    lines
}

/// `Numbers since 3 Dec; the store keeps the newest 90 days that have runs.`
pub(in crate::pages::activity) fn since(cx: &Cx<'_>, data: &Data) -> String {
    let mut words = match (data.kept, data.oldest) {
        (true, None) => format!(
            "The day of the oldest kept run is unknown, because the local time is; the store keeps the newest {} days that have runs.",
            data.keep_days
        ),
        (_, Some(age)) => {
            let day = cx
                .facts
                .time
                .day_name(age)
                .unwrap_or_else(|| format!("{age} days ago"));
            format!(
                "Numbers since {day}; the store keeps the newest {} days that have runs.",
                data.keep_days
            )
        }
        (false, None) => "The store has no runs yet.".to_owned(),
    };
    if data.left_out > 0 {
        words.push_str(&format!(
            " {} small groups were left out to stay quick.",
            fmt::number(data.left_out)
        ));
    }
    words
}
