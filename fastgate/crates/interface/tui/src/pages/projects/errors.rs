//! The projects on Errors: what fails in each now, what is new, and how often its runs fail.

use super::{Row, Table, Who, ranked, shown};
use crate::cx::Cx;
use crate::fmt;
use crate::model::totals::Outcomes;
use crate::pages::errors::Errors as Page;
use crate::pages::projects::week::weeks;
use crate::pages::{Column, Sort, Tile, Val};
use crate::say;
use crate::theme::Role;
use crate::widgets::dash;
use fastgate_status::{CauseState, FailureCause};
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

pub(super) struct Errors;

#[derive(Default)]
pub(super) struct Of {
    failing: u64,
    not_run: u64,
    /// The tests that pass now and came back after a pass before.
    sometimes: u64,
    fresh: u64,
    runs: Outcomes,
    last: Option<Last>,
}

/// The failure that was met last.
struct Last {
    ms: i64,
    /// `api`, and the test or what went wrong.
    target: String,
    what: String,
}

const NOW: &str = "Fails now";
const SOMETIMES: &str = "Sometimes";
const NEW: &str = "New today";
const FAILED: &str = "Failed runs";
const LAST: &str = "Last failure";

/// The cells of the failed runs without the number of all.
const SHORT: u16 = 11;
/// The cells of a time such as `14:24`, and of a day such as `Fri`.
const WHEN: u16 = 6;

impl Table for Errors {
    type Of = Of;
    type Sums = Page;

    fn sorts() -> &'static [Sort] {
        const SORTS: &[Sort] = &[
            Sort::up(super::PROJECT),
            Sort::down(NOW),
            Sort::down(FAILED),
            Sort::down(LAST),
        ];
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            (
                NOW,
                "✗ counts the causes that fail in some worktree now, and ! those that keep work \
                 from starting, such as a missing program. They count whatever day they were met.",
            ),
            (
                SOMETIMES,
                "Tests that pass now and have come back after a pass before.",
            ),
            (NEW, "Causes that were met today for the first time."),
            (
                FAILED,
                "Runs that ended with a failure in the last 7 days, of all that ended, and their \
                 share. A run that a person stopped does not count.",
            ),
            (
                LAST,
                "When a failure was met last, where, and in which test.",
            ),
        ]
    }

    fn about() -> &'static str {
        "Every project with what fails in it, the ones that fail now first. Enter opens a project \
         with each cause."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, Page) {
        let page = Page::read(cx);
        let mut of = by_project(&page);
        if let Ok(c) = cx.commands() {
            for (project, week) in weeks(c) {
                of.entry(project.to_owned()).or_default().runs = week.outcomes;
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
        rows.sort_by_key(|row| {
            let of = &row.of;
            let last = of.last.as_ref().map(|last| last.ms);
            Reverse((of.failing, of.not_run, of.sometimes, last))
        });
        (rows, page)
    }

    fn tiles(cx: &Cx<'_>, page: &Page) -> Vec<Tile> {
        page.numbers(cx)
    }

    fn sections(_: &Cx<'_>, _: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let columns = |failed: u16| {
            vec![
                (0, Column::left(NOW, 9)),
                (2, Column::right(SOMETIMES, 9)),
                (1, Column::right(NEW, 9)),
                (0, Column::right(FAILED, failed)),
                (0, Column::rest(LAST)),
            ]
        };
        // `128 of 1,204, 11%` gives way to `128, 11%` before a column goes.
        let long = columns(17);
        let whole = ranked(&long, WHEN + 12, cells);
        let columns = match whole.len() == long.len() {
            true => whole,
            false => ranked(&columns(SHORT), 12, cells),
        };
        vec![("Projects", columns)]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        let t = cx.theme;
        let count = |n: u64| match n {
            0 => Line::from(dash(t)),
            n => Line::raw(fmt::number(n)),
        };
        match column {
            NOW => now(cx, of),
            SOMETIMES if of.sometimes > 0 => {
                Line::from(t.span(Role::Warn, format!("~ {}", fmt::number(of.sometimes))))
            }
            SOMETIMES => Line::from(dash(t)),
            NEW => count(of.fresh),
            FAILED => {
                let (some, all) = (of.runs.failed, of.runs.runs());
                let Some(share) = fmt::percent(some, all) else {
                    return Line::from(dash(t));
                };
                let some = fmt::number(some);
                // One form in the whole column, so the numbers can be held against each other.
                Line::raw(match cells <= SHORT {
                    true => format!("{some}, {share}"),
                    false => format!("{some} of {}, {share}", fmt::number(all)),
                })
            }
            _ => of
                .last
                .as_ref()
                .map_or_else(|| Line::from(dash(t)), |last| last.cell(cx, cells)),
        }
    }

    fn explain(_: &Cx<'_>, page: &Page) -> Vec<(String, String)> {
        page.cut().into_iter().collect()
    }
}

/// `✗ 2 ! 1`: what fails, and what could not run.
fn now(cx: &Cx<'_>, of: &Of) -> Line<'static> {
    let t = cx.theme;
    let parts = [(of.failing, "✗", Role::Bad), (of.not_run, "!", Role::Warn)];
    let mut line = Line::default();
    for (n, sign, role) in parts.into_iter().filter(|(n, ..)| *n > 0) {
        if !line.spans.is_empty() {
            line.push_span(Span::raw(" "));
        }
        line.push_span(t.span(role, format!("{sign} {}", fmt::number(n))));
    }
    match line.spans.is_empty() {
        true => Line::from(dash(t)),
        false => line,
    }
}

/// What the causes say of each project. The runs come from the days.
fn by_project(page: &Page) -> BTreeMap<String, Of> {
    let mut out: BTreeMap<String, Of> = BTreeMap::new();
    for (cause, fresh) in page.causes() {
        let newest = cause.newest();
        let of = out.entry(newest.project.clone()).or_default();
        match cause.now() {
            CauseState::Failing => of.failing += 1,
            CauseState::NotRun => of.not_run += 1,
            CauseState::Sometimes => of.sometimes += u64::from(cause.tests().max(1)),
            CauseState::Passes | CauseState::Gone => {}
        }
        of.fresh += u64::from(fresh);
        if of.last.as_ref().is_none_or(|last| last.ms < newest.last_ms) {
            of.last = Some(Last::of(newest));
        }
    }
    out
}

fn vals(cx: &Cx<'_>, id: &str, of: &Of) -> Vec<Val> {
    let some = |n: u64| match n {
        0 => Val::Missing,
        n => Val::Num(n),
    };
    let last = of.last.as_ref();
    let last = last.and_then(|last| u64::try_from(last.ms).ok());
    vec![
        Val::Text(cx.facts.names.project(id).to_lowercase()),
        // One that fails comes before any number of those that could not run.
        some(of.failing * 10_000 + of.not_run),
        some(of.runs.failed),
        last.map_or(Val::Missing, Val::Num),
    ]
}

impl Last {
    fn of(cause: &FailureCause) -> Self {
        let test = cause.cases.first();
        let test = test.map(|test| say::cause::short_test(test).to_owned());
        Self {
            ms: cause.last_ms,
            target: cause.target.clone(),
            what: test
                .or_else(|| say::cause::line(&cause.cause))
                .unwrap_or_default(),
        }
    }

    /// `14:24  api  create_returns_201`, as much of it as fits.
    fn cell(&self, cx: &Cx<'_>, cells: u16) -> Line<'static> {
        let when = cx.facts.time.short(self.ms);
        let left = usize::from(cells.saturating_sub(WHEN + 1));
        let mut line = Line::raw(format!("{when:<0$}", usize::from(WHEN)));
        if left < 6 {
            return line;
        }
        let target = fmt::fit(&self.target, left);
        let left = left.saturating_sub(fmt::cells(&target) + 2);
        line.push_span(Span::raw(target));
        if left > 6 && !self.what.is_empty() {
            let what = fmt::fit(&self.what, left);
            line.push_span(cx.theme.span(Role::Dim, format!("  {what}")));
        }
        line
    }
}
