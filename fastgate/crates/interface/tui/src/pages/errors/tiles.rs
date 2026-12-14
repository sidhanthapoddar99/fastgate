//! The key numbers: what fails now, what is new, how often runs fail, and what could not run.
//! Without any run nothing was looked at, so they show a dash.

use super::Errors;
use super::row::Row;
use crate::cx::Cx;
use crate::fmt::{self, count, percent};
use crate::model::time::DAY_MS;
use crate::model::totals::{Outcomes, Range, Window, all_counted, outcomes};
use crate::pages::{self, Tile, Told};
use crate::say::{self, fitting};
use crate::theme::Role;
use crate::widgets::dash;
use crate::widgets::strip::from_zero;
use fastgate_status::{CauseState, Commands};
use ratatui::text::{Line, Span};

/// How the runs of the range went, worked out with the rows.
pub(super) struct Sums {
    pub(super) now: Outcomes,
    before: Outcomes,
    /// Whether every day before was counted.
    before_counted: bool,
    not_run_today: u64,
    /// Failed runs, a day or a week in each cell, and the word for one of them.
    strip: (String, &'static str),
    /// fastgate counts for less than a day, so nothing can be called new.
    young: bool,
}

pub(super) fn sums(cx: &Cx<'_>, c: &Commands) -> Sums {
    let project = cx.scope.project.as_deref();
    let range = cx.scope.range;
    let failed = |from: u32, to: u32| {
        let days = outcomes(c, project, Window { from, to });
        (days.runs() > 0).then_some(days.failed)
    };
    let strip = if range == Range::Month {
        let weeks: Vec<_> = (0..4).rev().map(|w| failed(w * 7, w * 7 + 6)).collect();
        (from_zero(&weeks), "a week")
    } else {
        let days: Vec<_> = (0..7).rev().map(|age| failed(age, age)).collect();
        (from_zero(&days), "a day")
    };
    let now = i64::try_from(cx.now_ms).unwrap_or(i64::MAX);
    Sums {
        now: outcomes(c, project, range.window()),
        before: outcomes(c, project, range.before()),
        before_counted: all_counted(c, &cx.facts.time, range.before()),
        not_run_today: outcomes(c, project, Range::Today.window()).not_run,
        strip,
        young: c
            .oldest_ms
            .is_some_and(|ms| now.saturating_sub(ms) < DAY_MS),
    }
}

type Tell = pages::Tell<Row, Sums>;

const SMALL: &[(&str, u16, Tell)] = &[
    ("Failing now", 20, failing),
    ("New today", 20, new),
    ("Failed runs", 21, failed),
    ("Could not run", 18, not_run),
];
const WIDE: &[(&str, u16, Tell)] = &[
    ("Failing now", 25, failing),
    ("New today", 25, new),
    ("Failed runs", 26, failed),
    ("Sometimes fails", 24, sometimes),
    ("Could not run", 19, not_run),
];

/// Five tiles where the row holds them at their own widths, else four. Four that it does not
/// hold each take an even share of the row, which is what the frame then draws.
pub(super) fn tiles(cx: &Cx<'_>, page: &Errors) -> Vec<Tile> {
    let widths = |parts: &[(&str, u16, Tell)]| parts.iter().map(|part| part.1).collect::<Vec<_>>();
    let parts = match () {
        () if cx.tiles_hold(&widths(WIDE)) => WIDE.to_vec(),
        () if cx.tiles_hold(&widths(SMALL)) => SMALL.to_vec(),
        () => {
            let room = u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 2;
            SMALL
                .iter()
                .map(|&(label, _, tell)| (label, room, tell))
                .collect()
        }
    };
    pages::tiles(cx, &page.rows, &page.sums, &parts)
}

fn none(cx: &Cx<'_>, sums: &Sums) -> Told {
    let value = match sums.now.runs() {
        0 => Line::from(dash(cx.theme)),
        _ => Line::raw("none"),
    };
    (value, Line::default())
}

fn failing(cx: &Cx<'_>, rows: &[Row], sums: &Sums, room: usize) -> Told {
    let fails = |r: &&Row| r.cause.now() == CauseState::Failing;
    let rows: Vec<&Row> = rows.iter().filter(fails).collect();
    if rows.is_empty() {
        return none(cx, sums);
    }
    let text = format!("✗ {}", count(rows.len() as u64, "cause", "causes"));
    let value = Line::from(cx.theme.span(Role::Bad, text));
    (value, Line::raw(places(cx, &rows, room)))
}

fn new(cx: &Cx<'_>, rows: &[Row], sums: &Sums, room: usize) -> Told {
    if sums.young {
        return (Line::from(dash(cx.theme)), Line::default());
    }
    let rows: Vec<&Row> = rows.iter().filter(|r| r.fresh).collect();
    if rows.is_empty() {
        return none(cx, sums);
    }
    let text = count(rows.len() as u64, "cause", "causes");
    (Line::raw(text), Line::raw(places(cx, &rows, room)))
}

/// `both in harbor`: the projects of these causes, or the targets when the page shows one project.
fn places(cx: &Cx<'_>, rows: &[&Row], room: usize) -> String {
    let one_project = cx.scope.project.is_some();
    let mut names: Vec<String> = Vec::new();
    for row in rows {
        let name = if one_project {
            row.target()
        } else {
            row.project(cx)
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let all = match (names.len(), rows.len()) {
        (1, 2) => "both ",
        (1, 3..) => "all ",
        _ => "",
    };
    let kind = match one_project {
        true => ("target", "targets"),
        false => ("project", "projects"),
    };
    let count = fmt::count(names.len() as u64, kind.0, kind.1);
    let texts = [
        format!("{all}in {}", say::list(&names)),
        format!("in {count}"),
        count,
    ];
    fitting(&texts, room)
}

/// How many runs failed of all, and whether that share moved against the time before.
fn failed(cx: &Cx<'_>, _: &[Row], sums: &Sums, room: usize) -> Told {
    let now = sums.now;
    let Some(share) = percent(now.failed, now.runs()) else {
        return (Line::from(dash(cx.theme)), Line::default());
    };
    let (some, all) = (fmt::number(now.failed), fmt::number(now.runs()));
    let value = [
        format!("{some} of {all}, {share}"),
        format!("{some}, {share}"),
    ];
    (
        Line::raw(fitting(&value, room)),
        against(cx, sums, &share, room),
    )
}

/// The failed runs of each day, and the share of the time before with the way it went.
fn against(cx: &Cx<'_>, sums: &Sums, share: &str, room: usize) -> Line<'static> {
    let (now, before) = (sums.now, sums.before);
    let (strip, each) = &sums.strip;
    let rate = |o: Outcomes| o.failed as f64 / o.runs().max(1) as f64;
    let (was, change) = match percent(before.failed, before.runs()) {
        None if !sums.before_counted => ("not counted before".to_owned(), ""),
        None => ("none before".to_owned(), ""),
        Some(was) => {
            let change = match () {
                () if was == share || !differs(rate(now), rate(before)) => "",
                () if rate(now) > rate(before) => " ▲",
                () => " ▼",
            };
            (format!("was {was}"), change)
        }
    };
    let mut context = Line::default();
    let whole = format!("{each} {strip} {was}{change}");
    if fmt::cells(&whole) <= room {
        context.push_span(Span::raw(format!("{each} ")));
        context.push_span(cx.theme.span(Role::Measure, strip.clone()));
        context.push_span(Span::raw(" "));
    }
    context.push_span(Span::raw(was));
    let role = match change {
        " ▲" => Role::Warn,
        _ => Role::Dim,
    };
    context.push_span(cx.theme.span(role, change));
    context
}

/// A share that moved by less than a twentieth of itself is the same share, as for times.
fn differs(now: f64, before: f64) -> bool {
    (now - before).abs() >= before * 0.05
}

fn sometimes(cx: &Cx<'_>, rows: &[Row], sums: &Sums, _: usize) -> Told {
    let rows = rows
        .iter()
        .filter(|r| r.cause.now() == CauseState::Sometimes);
    match rows.map(|r| u64::from(r.cause.tests().max(1))).sum() {
        0 => none(cx, sums),
        tests => (
            Line::raw(count(tests, "test", "tests")),
            Line::raw("came back after a pass"),
        ),
    }
}

fn not_run(cx: &Cx<'_>, rows: &[Row], sums: &Sums, _: usize) -> Told {
    let runs = sums.now.not_run;
    if runs == 0 {
        return none(cx, sums);
    }
    let text = count(runs, "run", "runs");
    // Only what still cannot run needs a person now.
    let value = match rows.iter().any(|r| r.cause.now() == CauseState::NotRun) {
        true => Line::from(cx.theme.span(Role::Warn, format!("! {text}"))),
        false => Line::raw(text),
    };
    let today = match (cx.scope.range, sums.not_run_today) {
        (Range::Today, _) => String::new(),
        (_, 0) => "none today".into(),
        (_, n) => format!("{} today", fmt::number(n)),
    };
    (value, Line::raw(today))
}
