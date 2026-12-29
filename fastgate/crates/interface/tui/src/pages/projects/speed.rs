//! The projects on Speed: the usual run of each, how that went over the week, and which of its
//! checks got slower.

use super::week::{DAYS, paces};
use super::{Row, Table, Who, ranked, shown};
use crate::cx::Cx;
use crate::fmt;
use crate::model::speed::{Change, SpeedRow, spread_middle};
use crate::model::sum::Sum;
use crate::pages::projects::detail::Part;
use crate::pages::speed::Speed as Page;
use crate::pages::{Column, Sort, Tile, Val};
use crate::say::fitting;
use crate::theme::Role;
use crate::widgets::{cut, dash, strip};
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

pub(super) struct Speed;

#[derive(Default)]
pub(super) struct Of {
    usual: Option<u64>,
    before: Option<u64>,
    /// The middle time of each day.
    days: [Option<u64>; DAYS],
    /// The checks that got slower, the largest rise first.
    slower: Vec<Slower>,
    /// How many checks have a time before to compare with.
    compared: usize,
    saved: Sum,
}

struct Slower {
    target: String,
    usual: u64,
    by: u64,
    pct: u32,
}

const USUAL: &str = "Usual run";
const DAY: &str = "7 days";
const AGAINST: &str = "Before";
const SLOWER: &str = "Got slower";
const SAVED: &str = "Saved";

impl Table for Speed {
    type Of = Of;
    type Sums = Page;

    fn sorts() -> &'static [Sort] {
        const SORTS: &[Sort] = &[
            Sort::up(super::PROJECT),
            Sort::down(USUAL),
            Sort::down(SLOWER),
            Sort::down(SAVED),
        ];
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            (
                USUAL,
                "The middle of the whole times of all runs of the last 7 days, whatever they ran.",
            ),
            (
                DAY,
                "One sign for each day, today at the right. `▄` is the usual time before, and each \
                 step up or down is 10%. `·` is a day without a run.",
            ),
            (
                AGAINST,
                "The usual run of the week before. It has no mark, because more small runs make \
                 it shorter and no check got faster by that.",
            ),
            (
                SLOWER,
                "The checks whose own usual time rose by 1 second and 5% or more against the week \
                 before, the largest rise first.",
            ),
            (
                SAVED,
                "How long the reused checks took when they last ran. Checks run side by side, so \
                 a run gets shorter by less.",
            ),
        ]
    }

    fn about() -> &'static str {
        "How long the runs of each project take, the projects with a check that got slower first. \
         Enter opens a project with each check."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, Page) {
        let page = Page::read(cx);
        let mut of = by_project(&page);
        if let Ok(c) = cx.commands() {
            for (project, pace) in paces(c) {
                let of = of.entry(project.to_owned()).or_default();
                of.usual = spread_middle(&pace.now);
                of.before = spread_middle(&pace.before);
                of.days = pace.days.map(|day| day.rank(50));
            }
        }
        let row = |id: &String| {
            let of = of.remove(id).unwrap_or_default();
            Row {
                who: Who::Project(id.clone()),
                group: 0,
                vals: vals(cx, id, &of),
                of,
            }
        };
        let mut rows: Vec<Row<Of>> = shown(cx).map(row).collect();
        rows.sort_by_key(|row| Reverse((row.of.slower.first().map(|s| s.by), row.of.usual)));
        (rows, page)
    }

    fn tiles(cx: &Cx<'_>, page: &Page) -> Vec<Tile> {
        page.numbers(cx)
    }

    fn sections(_: &Cx<'_>, _: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let columns = [
            (0, Column::right(USUAL, 9)),
            (0, Column::left(DAY, 7)),
            (2, Column::left(AGAINST, 12)),
            (0, Column::rest(SLOWER)),
            (1, Column::right(SAVED, 9)),
        ];
        vec![("Projects", ranked(&columns, 18, cells))]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        let t = cx.theme;
        let none = || Line::from(dash(t));
        match column {
            USUAL => of.usual.map_or_else(none, |ms| Line::raw(fmt::took(ms))),
            DAY => Line::from(t.span(Role::Measure, strip::around(&of.days, of.before))),
            AGAINST => of.before.map_or_else(none, |ms| {
                Line::from(t.span(Role::Dim, format!("was {}", fmt::took(ms))))
            }),
            SAVED if of.saved.of == 0 => none(),
            SAVED if of.saved.unknown() => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
            SAVED => Line::raw(of.saved.show(fmt::took)),
            _ => slower(cx, of, cells),
        }
    }

    /// Each check that got slower, with its time and how much that is more.
    fn part(cx: &Cx<'_>, of: &Of, width: u16) -> Option<Part> {
        let t = cx.theme;
        let longest = of.slower.iter().map(|s| fmt::cells(&s.target)).max();
        let name = longest.unwrap_or(0).min(usize::from(width / 2));
        let line = |s: &Slower| {
            let target = fmt::fit(&s.target, name);
            let line = Line::from(vec![
                t.span(Role::Warn, "▲ "),
                Span::raw(format!("{target:<name$}  {:>7}", fmt::took(s.usual))),
                t.span(
                    Role::Dim,
                    format!("  {} slower, {}%", fmt::took(s.by), s.pct),
                ),
            ]);
            cut(line, width)
        };
        let lines = match of.slower.is_empty() {
            true => vec![Line::from(t.span(Role::Dim, nothing(of)))],
            false => of.slower.iter().map(line).collect(),
        };
        Some(("Got slower", lines))
    }
}

/// Why no check is named.
fn nothing(of: &Of) -> &'static str {
    match of.compared {
        0 => "nothing to compare",
        _ => "none by 1s or more",
    }
}

/// `▲ 2  api, web`: how many, and as many names as fit, the largest rise first.
fn slower(cx: &Cx<'_>, of: &Of, cells: u16) -> Line<'static> {
    let t = cx.theme;
    if of.slower.is_empty() {
        return match of.compared {
            0 => Line::from(dash(t)),
            _ => Line::from(t.span(Role::Dim, "none")),
        };
    }
    let count = format!("▲ {}", of.slower.len());
    let room = usize::from(cells).saturating_sub(fmt::cells(&count) + 2);
    let names: Vec<&str> = of.slower.iter().map(|s| s.target.as_str()).collect();
    let some = (1..=names.len()).rev().map(|shown| {
        let more = names.len() - shown;
        let said = names[..shown].join(", ");
        match more {
            0 => said,
            more => format!("{said} +{more}"),
        }
    });
    let named = fitting(&some.collect::<Vec<_>>(), room);
    let mut line = Line::from(t.span(Role::Warn, count));
    if room > 3 {
        line.push_span(Span::raw(format!("  {named}")));
    }
    line
}

/// What the checks say of each project. The times of its runs come from the days.
fn by_project(page: &Page) -> BTreeMap<String, Of> {
    let mut out: BTreeMap<String, Of> = BTreeMap::new();
    for check in page.checks() {
        let of = out.entry(check.project.clone()).or_default();
        let saved = &check.totals.saved_ms;
        of.saved.add(saved.known, saved.missing, saved.of);
        of.compared += usize::from(check.change != Change::Unknown);
        of.slower.extend(Slower::of(check));
    }
    for of in out.values_mut() {
        of.slower.sort_by_key(|slower| Reverse(slower.by));
    }
    out
}

impl Slower {
    fn of(check: &SpeedRow) -> Option<Self> {
        match (check.change, check.usual) {
            (Change::Slower { by, pct }, Some(usual)) => Some(Self {
                target: check.target.clone(),
                usual,
                by,
                pct,
            }),
            _ => None,
        }
    }
}

fn vals(cx: &Cx<'_>, id: &str, of: &Of) -> Vec<Val> {
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    let saved = (of.saved.of > 0 && !of.saved.unknown()).then_some(of.saved.known);
    vec![
        Val::Text(cx.facts.names.project(id).to_lowercase()),
        num(of.usual),
        num(of.slower.first().map(|slower| slower.by)),
        num(saved),
    ]
}
