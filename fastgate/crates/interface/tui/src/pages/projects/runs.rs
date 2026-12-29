//! The projects on Runs: what runs in each now, how its last run went, and its week.

use super::week::{Week, weeks};
use super::{Row, Table, Who, shown};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::runs::{outcome, run_ended, run_name};
use crate::model::speed::spread_middle;
use crate::pages::{Column, Sort, Tile, Val};
use crate::say::fitting;
use crate::shell::layout::needs;
use crate::theme::Role;
use crate::widgets::{dash, strip};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

const RUNNING: usize = 0;
const QUIET: usize = 1;

pub(super) struct Runs;

pub(super) struct Of {
    running: usize,
    waiting: usize,
    /// The run that ended last in any of its checkouts.
    last: Option<Last>,
    week: Week,
    usual: Option<u64>,
}

struct Last {
    result: String,
    ended_ms: i64,
    /// `full in slot-3`.
    what: String,
}

const NOW: &str = "Now";
const LAST: &str = "Last run";
const RUNS: &str = "Runs";
const DAYS: &str = "Each day";
const OK: &str = "OK";
const USUAL: &str = "Usual";

impl Table for Runs {
    type Of = Of;
    type Sums = ();

    fn sorts() -> &'static [Sort] {
        const SORTS: &[Sort] = &[
            Sort::up(super::PROJECT),
            Sort::down(LAST),
            Sort::down(RUNS),
            Sort::up(OK),
            Sort::down(USUAL),
        ];
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            (
                "Last run",
                "The run that ended last in any worktree of the project, a full one or not.",
            ),
            (
                "Runs, OK",
                "How many runs the project had in the last 7 days, and the share of them that \
                 passed. A run that a person stopped is in neither.",
            ),
            (
                "Each day",
                "How many runs each of the 7 days had, today last, against the project's busiest \
                 day. · is a day without a run.",
            ),
            (
                "Usual",
                "The middle of the whole times of those runs, the wait included.",
            ),
        ]
    }

    fn about() -> &'static str {
        "Every project that fastgate knows on this machine, the ones where something runs first. \
         Enter opens a project with all its runs."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, ()) {
        let mut weeks = cx.commands().map_or_else(|_| BTreeMap::new(), weeks);
        let live = live(cx);
        let last = last(cx);
        let mut rows: Vec<Row<Of>> = shown(cx)
            .map(|id| {
                let (running, waiting) = live.get(id.as_str()).copied().unwrap_or_default();
                let week = weeks.remove(id.as_str()).unwrap_or_default();
                let of = Of {
                    running,
                    waiting,
                    last: last.get(id.as_str()).map(|run| Last::of(cx, run)),
                    usual: spread_middle(&week.wholes),
                    week,
                };
                Row {
                    who: Who::Project(id.clone()),
                    group: if running + waiting > 0 {
                        RUNNING
                    } else {
                        QUIET
                    },
                    vals: vals(cx, id, &of),
                    of,
                }
            })
            .collect();
        let ended = |row: &Row<Of>| row.of.last.as_ref().map(|last| last.ended_ms);
        rows.sort_by_key(|row| (row.group, Reverse(ended(row))));
        (rows, ())
    }

    fn tiles(cx: &Cx<'_>, (): &()) -> Vec<Tile> {
        crate::pages::runs::tiles(cx)
    }

    fn sections(_: &Cx<'_>, rows: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let live = |row: &&Row<Of>| row.group == RUNNING;
        let now = |long: bool| {
            let texts = rows.iter().filter(live).map(|row| now(&row.of, long));
            let cells = texts.map(|text| fmt::cells(&text)).max().unwrap_or(0);
            u16::try_from(cells).unwrap_or(0).max(3)
        };
        let set = Set::fitting(cells, now(true), now(false));
        vec![
            ("Running now", set.columns()),
            ("Not running", set.columns()),
        ]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        let t = cx.theme;
        let none = || Line::from(dash(t));
        let runs = of.week.outcomes.runs();
        match column {
            NOW if of.running + of.waiting == 0 => none(),
            NOW => {
                let role = if of.running > 0 {
                    Role::Info
                } else {
                    Role::Warn
                };
                let texts = [now(of, true), now(of, false)];
                Line::from(t.span(role, fitting(&texts, usize::from(cells))))
            }
            LAST => match (&of.last, cx.last_runs()) {
                (Some(last), _) => last.cell(cx, cells),
                (None, Err(Gap::Reading)) => Line::from(t.span(Role::Dim, "reading…")),
                (None, _) => none(),
            },
            RUNS if runs == 0 => none(),
            RUNS => Line::raw(fmt::number(runs)),
            DAYS => {
                let days = of.week.days.map(|n| (n > 0).then_some(n));
                Line::from(t.span(Role::Info, strip::from_zero(&days)))
            }
            OK => {
                let o = &of.week.outcomes;
                fmt::percent(o.passed, o.runs()).map_or_else(none, Line::raw)
            }
            _ => of.usual.map_or_else(none, |ms| Line::raw(fmt::took(ms))),
        }
    }
}

/// `2 running, 1 waiting`, or `2 run, 1 waits`.
fn now(of: &Of, long: bool) -> String {
    let words = match long {
        true => ["running", "waiting"],
        false => ["run", "wait"],
    };
    let parts = [of.running, of.waiting].into_iter().zip(words);
    let parts = parts.filter(|(n, _)| *n > 0);
    let parts: Vec<String> = parts.map(|(n, word)| format!("{n} {word}")).collect();
    parts.join(", ")
}

/// How many runs of each project go on, and how many wait.
fn live<'a>(cx: &Cx<'a>) -> BTreeMap<&'a str, (usize, usize)> {
    let mut out: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    if let Ok(q) = cx.queue() {
        for run in q.running.iter().filter(|run| !run.claim) {
            out.entry(&run.project).or_default().0 += 1;
        }
        for wait in &q.waiting {
            out.entry(&wait.project).or_default().1 += 1;
        }
    }
    out
}

/// The run of each project that ended last. The newest of every checkout are read for this list;
/// until they are, those of the newest runs stand in.
fn last<'a>(cx: &Cx<'a>) -> BTreeMap<&'a str, &'a CommandRun> {
    let runs = cx.last_runs().unwrap_or_else(|_| cx.runs());
    let mut out: BTreeMap<&str, &CommandRun> = BTreeMap::new();
    for run in runs {
        let last = out.entry(&run.project).or_insert(run);
        if run_ended(run) > run_ended(last) {
            *last = run;
        }
    }
    out
}

fn vals(cx: &Cx<'_>, id: &str, of: &Of) -> Vec<Val> {
    let o = &of.week.outcomes;
    let runs = o.runs();
    let ended = of
        .last
        .as_ref()
        .and_then(|l| u64::try_from(l.ended_ms).ok());
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    vec![
        Val::Text(cx.facts.names.project(id).to_lowercase()),
        num(ended),
        num(Some(runs).filter(|n| *n > 0)),
        num((o.passed * 1000).checked_div(o.runs())),
        num(of.usual),
    ]
}

/// The sign and the longest word of a result, and a space.
const RESULT: usize = 10;
/// `Fri 18:20`.
const WHEN: usize = 9;

impl Last {
    fn of(cx: &Cx<'_>, run: &CommandRun) -> Self {
        let within = cx.facts.names.within(&run.worktree);
        Self {
            result: run.result.clone(),
            ended_ms: run_ended(run),
            what: format!("{}{within}", run_name(run)),
        }
    }

    /// `✗ failed  14:24      full in slot-2`, as much of it as fits.
    fn cell(&self, cx: &Cx<'_>, cells: u16) -> Line<'static> {
        let (t, time) = (cx.theme, &cx.facts.time);
        let (sign, word, role) = outcome(&self.result);
        let room = usize::from(cells);
        let (long, short) = (time.when(self.ended_ms), time.short(self.ended_ms));
        let result = t.span(role, format!("{:<RESULT$}", format!("{sign} {word}")));
        if room < RESULT + fmt::cells(&short) {
            let when = Span::raw(format!(" {short}"));
            return Line::from(vec![t.span(role, sign), when]);
        }
        if room < RESULT + WHEN {
            return Line::from(vec![result, Span::raw(short)]);
        }
        let mut line = Line::from(vec![result, Span::raw(format!("{long:<WHEN$}"))]);
        let left = room - RESULT - WHEN;
        if left > 10 {
            let what = fmt::fit(&self.what, left - 2);
            line.push_span(t.span(Role::Dim, format!("  {what}")));
        }
        line
    }
}

/// Which columns there is room for, from the most to the fewest.
struct Set {
    now: u16,
    days: bool,
    usual: bool,
}

impl Set {
    /// `long` and `short`: the cells of the widest text about what runs now, in both forms.
    fn fitting(cells: u16, long: u16, short: u16) -> Self {
        let set = |now, days, usual| Self { now, days, usual };
        let sets = [
            (set(long, true, true), RESULT + WHEN),
            (set(short, true, true), RESULT + WHEN),
            (set(short, false, true), RESULT + 5),
            (set(short, false, true), 7),
        ];
        let fits = |(set, last): &(Self, usize)| {
            let last = u16::try_from(*last).unwrap_or(u16::MAX);
            needs(&set.columns()) + last <= cells
        };
        let found = sets.into_iter().find(fits);
        found.map_or(set(short, false, false), |(set, _)| set)
    }

    fn columns(&self) -> Vec<Column> {
        let mut columns = vec![
            Column::left(NOW, self.now),
            Column::rest(LAST),
            Column::right(RUNS, 6),
        ];
        if self.days {
            columns.push(Column::left(DAYS, 8));
        }
        columns.push(Column::right(OK, 4));
        if self.usual {
            columns.push(Column::right(USUAL, 7));
        }
        columns
    }
}
