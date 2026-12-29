//! The projects on Activity and on Analytics: how much each ran, tested and took, and under one row
//! all of them together. Activity says who started the runs, and Analytics where their time went.

use super::week::splits;
use super::{Row, Table, Who, ranked, shown};
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::model::totals::add_parts;
use crate::pages::activity::{Every, One};
use crate::pages::lists::Number;
use crate::pages::projects::detail::Part;
use crate::pages::{Column, Sort, Tile, Val};
use crate::theme::{Activity as Doing, Role};
use crate::widgets::{bar, dash, gap_word};
use fastgate_status::CommandParts;
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

pub(super) struct Activity;
pub(super) struct Analytics;

pub(super) struct Of {
    one: One,
    /// Where the time of its runs went, on Analytics.
    parts: CommandParts,
    /// The runs, or the time, of every project, which its share is of.
    whole: u64,
}

pub(super) struct Sums {
    every: Result<Every, Gap>,
    parts: CommandParts,
}

const RUNS: &str = "Runs";
const TESTS: &str = "Tests run";
const TIME: &str = "Time";
const OF_RUNS: &str = "Share of the runs";
const OF_TIME: &str = "Share of the time";
/// Its head explains the bars where it has room for that.
const WENT: &str = "Split";

const SORTS: &[Sort] = &[
    Sort::up(super::PROJECT),
    Sort::down(RUNS),
    Sort::down(TESTS),
    Sort::down(TIME),
];

const RUNS_SAY: (&str, &str) = (
    RUNS,
    "Commands that fastgate ran in the last 7 days: run, gate, lint and typecheck.",
);
const TESTS_SAY: (&str, &str) = (
    TESTS,
    "Test cases that ran, passed or not. A run that kept no count is left out.",
);
const TIME_SAY: (&str, &str) = (
    TIME,
    "The whole time of each run added up, waiting included. Two runs at once count twice.",
);

impl Table for Activity {
    type Of = Of;
    type Sums = Sums;

    fn sorts() -> &'static [Sort] {
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            RUNS_SAY,
            TESTS_SAY,
            TIME_SAY,
            (OF_RUNS, "The project's part of all runs of these days."),
        ]
    }

    fn about() -> &'static str {
        "Who runs fastgate, and in which projects. The first row is every project as one. Enter \
         opens a row with its days, its agents and what it took of the machine."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, Sums) {
        let every = cx.activity().map(|a| Every::of(cx, a));
        let sums = Sums {
            every,
            parts: CommandParts::default(),
        };
        (rows(cx, &sums, &BTreeMap::new(), One::runs), sums)
    }

    fn tiles(cx: &Cx<'_>, sums: &Sums) -> Vec<Tile> {
        match &sums.every {
            Ok(every) => every.tiles(cx),
            Err(gap) => {
                let names = ["Runs", "Tests run", "Time spent", "Threads busy"];
                missing(cx, &names, gap)
            }
        }
    }

    fn sections(_: &Cx<'_>, _: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let columns = [
            (0, Column::right(RUNS, 7)),
            (1, Column::right(TESTS, 10)),
            (0, Column::right(TIME, 9)),
            (0, Column::rest(OF_RUNS)),
        ];
        vec![("Projects", ranked(&columns, 17, cells))]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        match column {
            OF_RUNS => share(cx, (of.one.runs(), of.whole), cells),
            _ => of.cell(cx, column),
        }
    }

    fn part(cx: &Cx<'_>, of: &Of, _: u16) -> Option<Part> {
        if let Some(line) = unread(cx) {
            return Some(("Started by", vec![line]));
        }
        let mut lines = of.one.starters(cx);
        if lines.is_empty() {
            lines.push(Line::from(cx.theme.span(Role::Dim, "nobody in 7 days")));
        }
        Some(("Started by", lines))
    }
}

impl Table for Analytics {
    type Of = Of;
    type Sums = Sums;

    fn sorts() -> &'static [Sort] {
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            RUNS_SAY,
            TESTS_SAY,
            TIME_SAY,
            (
                OF_TIME,
                "The project's part of the time of all runs of these days.",
            ),
            (
                "Wait, Build, Test, Other",
                "Where that time went. Other is getting ready, finishing up and what no part of \
                 the run names. A stopped run says nothing of it.",
            ),
        ]
    }

    fn about() -> &'static str {
        "Where the time went, by project. The first row is every project as one. Enter opens a \
         row with what `fastgate analyze` says of it."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, Sums) {
        let every = cx.activity().map(|a| Every::of(cx, a));
        let by = cx.commands().map_or_else(|_| BTreeMap::new(), splits);
        let mut parts = CommandParts::default();
        by.values().for_each(|of| add_parts(&mut parts, of));
        let sums = Sums { every, parts };
        (rows(cx, &sums, &by, One::time_ms), sums)
    }

    fn tiles(cx: &Cx<'_>, sums: &Sums) -> Vec<Tile> {
        const NAMES: [&str; 5] = [
            "Time spent",
            "Waiting",
            "Building",
            "Testing",
            "Saved by reuse",
        ];
        let most = if cx.page == Width::Compact { 4 } else { 5 };
        let every = match &sums.every {
            Ok(every) => every,
            Err(gap) => return missing(cx, &NAMES[..most], gap),
        };
        let runs = fmt::count(every.all.runs(), "run", "runs");
        let whole = whole_parts(&sums.parts);
        let went = |name, doing: Doing| {
            if whole == 0 {
                return match every.all.runs() {
                    0 => Number::new(name, &["—".into()], &[]),
                    _ => Number::missing(name, &Gap::Unknown(String::new())),
                };
            }
            let ms = doing.of(&sums.parts);
            let share = fmt::percent(ms, whole).unwrap_or_else(|| "—".into());
            Number::new(name, &[share], &[fmt::took(ms)])
        };
        let saved = match every.all.saved() {
            (0, true) => Number::missing(NAMES[4], &Gap::Unknown(String::new())),
            (ms, more) => Number::new(
                NAMES[4],
                &[format!("{}{}", fmt::took(ms), if more { "+" } else { "" })],
                &["checks not repeated".into(), "not repeated".into()],
            ),
        };
        let numbers = [
            Number::new(
                NAMES[0],
                &[fmt::took(every.all.time_ms())],
                &[format!("by {runs}"), runs],
            ),
            went(NAMES[1], Doing::Wait),
            went(NAMES[2], Doing::Build),
            went(NAMES[3], Doing::Test),
            saved,
        ];
        dim_unknown(cx, Number::tiles(cx, &numbers, most))
    }

    fn sections(_: &Cx<'_>, _: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let columns = [
            (0, Column::right(RUNS, 7)),
            (2, Column::right(TESTS, 10)),
            (0, Column::right(TIME, 9)),
            (1, Column::left(OF_TIME, 17)),
            (0, Column::rest(WENT).of_bars()),
        ];
        vec![("Projects", ranked(&columns, 12, cells))]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        match column {
            OF_TIME => share(cx, (of.one.time_ms(), of.whole), cells),
            WENT if of.one.runs() == 0 => Line::from(dash(cx.theme)),
            WENT if whole_parts(&of.parts) == 0 => {
                Line::from(cx.theme.span(Role::Dim, fmt::UNKNOWN))
            }
            WENT => Line::from(bar::phases(cx.theme, &of.parts, cells)),
            _ => of.cell(cx, column),
        }
    }

    /// Each part of the time with its share.
    fn part(cx: &Cx<'_>, of: &Of, _: u16) -> Option<Part> {
        if let Some(line) = unread(cx) {
            return Some(("Time went", vec![line]));
        }
        let t = cx.theme;
        let whole = whole_parts(&of.parts);
        let line = |doing: &Doing| {
            let ms = doing.of(&of.parts);
            let share = fmt::percent(ms, whole)?;
            let word = doing.word();
            Some(Line::from(vec![
                t.swatch(*doing),
                Span::raw(format!(" {word:<5}  {:>8}", fmt::took(ms))),
                t.span(Role::Dim, format!("  {share:>4}")),
            ]))
        };
        let mut lines: Vec<Line<'static>> = Doing::ALL.iter().filter_map(line).collect();
        if lines.is_empty() {
            let text = match of.one.runs() {
                0 => "nothing in 7 days",
                _ => fmt::UNKNOWN,
            };
            lines.push(Line::from(t.span(Role::Dim, text)));
        }
        Some(("Time went", lines))
    }
}

fn whole_parts(parts: &CommandParts) -> u64 {
    Doing::ALL.iter().map(|doing| doing.of(parts)).sum()
}

fn unread(cx: &Cx<'_>) -> Option<Line<'static>> {
    let gap = cx.activity().err()?;
    Some(Line::from(cx.theme.span(Role::Dim, gap_word(&gap))))
}

fn dim_unknown(cx: &Cx<'_>, mut tiles: Vec<Tile>) -> Vec<Tile> {
    for tile in &mut tiles {
        let text = tile.value.to_string();
        if text == fmt::UNKNOWN || text == "—" {
            tile.value = Line::from(cx.theme.span(Role::Dim, text));
        }
    }
    tiles
}

fn missing(cx: &Cx<'_>, names: &[&'static str], gap: &Gap) -> Vec<Tile> {
    let numbers: Vec<Number> = names
        .iter()
        .map(|name| Number::missing(name, gap))
        .collect();
    Number::tiles(cx, &numbers, numbers.len())
}

/// All projects as one, and each of them, the one with the most of `by` first.
fn rows(
    cx: &Cx<'_>,
    sums: &Sums,
    parts: &BTreeMap<&str, CommandParts>,
    by: fn(&One) -> u64,
) -> Vec<Row<Of>> {
    let every = sums.every.as_ref().ok();
    let whole = every.map_or(0, |every| by(&every.all));
    let row = |who: Who, one: Option<&One>, parts: CommandParts| {
        let of = Of {
            one: one.cloned().unwrap_or_default(),
            parts,
            whole,
        };
        Row {
            vals: vals(&who.name(cx), &of),
            who,
            group: 0,
            of,
        }
    };
    let mut rows: Vec<Row<Of>> = shown(cx)
        .map(|id| {
            let one = every.and_then(|every| every.by.get(id));
            let parts = parts.get(id.as_str()).copied().unwrap_or_default();
            row(Who::Project(id.clone()), one, parts)
        })
        .collect();
    if rows.is_empty() {
        return rows;
    }
    rows.sort_by_key(|row| Reverse(by(&row.of.one)));
    rows.insert(0, row(Who::All, every.map(|every| &every.all), sums.parts));
    rows
}

fn vals(name: &str, of: &Of) -> Vec<Val> {
    let some = |n: u64| match n {
        0 => Val::Missing,
        n => Val::Num(n),
    };
    vec![
        Val::Text(name.to_lowercase()),
        some(of.one.runs()),
        some(of.one.tests().unwrap_or(0)),
        some(of.one.time_ms()),
    ]
}

impl Of {
    fn cell(&self, cx: &Cx<'_>, column: &str) -> Line<'static> {
        let t = cx.theme;
        if let (Err(gap), RUNS) = (cx.activity(), column) {
            return Line::from(t.span(Role::Dim, gap_word(&gap)));
        }
        if self.one.runs() == 0 {
            return Line::from(dash(t));
        }
        match column {
            RUNS => Line::raw(fmt::number(self.one.runs())),
            TIME => Line::raw(fmt::took(self.one.time_ms())),
            _ => match self.one.tests() {
                Some(tests) => Line::raw(fmt::number(tests)),
                None => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
            },
        }
    }
}

/// The bar of a share, and its percent.
fn share(cx: &Cx<'_>, (part, whole): (u64, u64), cells: u16) -> Line<'static> {
    const PERCENT: u16 = 5;
    let t = cx.theme;
    let Some(percent) = fmt::percent(part, whole).filter(|_| part > 0) else {
        return Line::from(dash(t));
    };
    // A bar across the whole page says no more than a short one.
    let room = cells.saturating_sub(PERCENT).min(40);
    let mut line = Line::from(bar::bar(t, Some(part as f64 / whole as f64), room));
    line.push_span(t.span(Role::Dim, format!("{percent:>0$}", usize::from(PERCENT))));
    line
}
