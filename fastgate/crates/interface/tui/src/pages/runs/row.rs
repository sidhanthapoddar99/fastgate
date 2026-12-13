//! The rows of the table: what one command is called, its columns at each width, and its cells.

use crate::copy::same_worktree;
use crate::cx::{Cx, Width};
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{
    Silent, outcome, run_in_range, run_name, run_reused, run_usual, run_written, silent,
};
use crate::model::sum::Sum;
use crate::pages::opened::timeline::lane;
use crate::pages::opened::{facts, fault};
use crate::pages::{Column, Item, RowKey, Val};
use crate::say;
use crate::theme::Role;
use crate::widgets::{bar, cut, dash, ends};
use fastgate_status::{CommandFailure, CommandRun, Commands};
use ratatui::text::{Line, Span};
use std::path::Path;

/// With fewer cells than this the count would leave no room for the cause.
const COUNTED: u16 = 20;
/// With fewer cells than this the place would take the room of the cause.
const PLACED: u16 = 46;

/// What is worked out once for each document.
pub(super) struct Row {
    /// Its place among the runs of the document.
    pub(super) at: usize,
    pub(super) started_ms: i64,
    pub(super) name: String,
    pub(super) usual_ms: Option<u64>,
    pub(super) written: Sum,
}

/// The listed commands of the project and the range, newest first.
pub(super) fn rows(cx: &Cx<'_>, c: &Commands) -> Vec<(Item, Row)> {
    let shown = c.runs.iter().enumerate();
    shown
        .filter(|(_, run)| cx.shows(&run.project) && run_in_range(cx, run))
        .map(|(at, run)| {
            let (name, written) = (run_name(run), run_written(run));
            let item = item(cx, run, &name, &written);
            let row = Row {
                at,
                started_ms: run.started_ms,
                name,
                usual_ms: run_usual(run, &c.runs),
                written,
            };
            (item, row)
        })
        .collect()
}

fn item(cx: &Cx<'_>, run: &CommandRun, name: &str, written: &Sum) -> Item {
    let project = cx.facts.names.project(&run.project);
    let (_, result, _) = outcome(&run.result);
    let here = same_worktree(Path::new(&run.worktree), &cx.doc.folder);
    let worktree = cx.facts.names.worktree(&run.worktree);
    let mut find = vec![project.as_str(), name, &worktree, result, &run.command];
    find.extend(run.targets.iter().map(|t| t.target.as_str()));
    find.extend(run.reused.iter().map(|t| t.target.as_str()));
    find.extend(run.failures.iter().map(|f| f.target.as_str()));
    find.extend(run.commit.as_deref());
    find.extend(run.filter.as_deref());
    find.extend(here.then_some("here"));
    let find = find.join(" ").to_lowercase();
    let none = run.targets.is_empty() || written.unknown();
    Item {
        key: RowKey(format!("run:{}", run.id)),
        group: 0,
        find,
        vals: vec![
            Val::Num(u64::try_from(run.started_ms).unwrap_or(0)),
            Val::Text(project.to_lowercase()),
            Val::Text(name.to_lowercase()),
            run.whole_ms.map_or(Val::Missing, Val::Num),
            if none {
                Val::Missing
            } else {
                Val::Num(written.known)
            },
        ],
    }
}

/// `old`: some rows are over a week old, and their date alone would make two of one day look the
/// same.
pub(super) fn columns(width: Width, old: bool) -> Vec<Column> {
    if width == Width::Compact {
        return vec![
            Column::left("Started", 9),
            Column::left("Result", 10),
            Column::left("Project", 9),
            Column::left("What ran", 9),
            // One for the mark of a slow run.
            Column::right("Time ", 8),
            Column::rest("· ░ ▓ █ ▒"),
            Column::right("Wrote", 8),
        ];
    }
    let wide = width == Width::Wide;
    let name = |cells: u16| if wide { cells + 4 } else { cells };
    let mut columns = vec![
        Column::left("Started", if old { 12 } else { 9 }),
        Column::left("Result", 10),
        Column::left("Project", name(9)),
        Column::left("What ran", name(10)),
        Column::left("Worktree", name(8)),
        Column::right("Whole time", 12),
        Column::rest("Where the time went"),
        Column::right("Wrote", 8),
        Column::right("Reused", 8),
    ];
    if wide {
        columns.extend([
            Column::right("Threads", 7),
            Column::right("Memory", 9),
            Column::right("Usual", 8),
        ]);
    }
    columns
}

/// One line per column of [`columns`].
pub(super) fn cells(
    cx: &Cx<'_>,
    row: &Row,
    run: &CommandRun,
    widths: &[u16],
) -> Vec<Line<'static>> {
    let (t, names) = (cx.theme, &cx.facts.names);
    let text = |text: String| Line::raw(text);
    let started = match widths.first() {
        Some(0..12) | None => brief(cx, run.started_ms),
        _ => say::moment(&cx.facts.time, run.started_ms),
    };
    let compact = cx.width == Width::Compact;
    let mut cells = vec![
        text(started),
        result(cx, run),
        text(names.project(&run.project)),
        text(row.name.clone()),
    ];
    if !compact {
        cells.push(text(names.worktree(&run.worktree)));
    }
    cells.push(whole(cx, row, run, compact));
    let bar_cells = widths.get(cells.len()).copied().unwrap_or(0);
    cells.push(instead(cx, run, bar_cells).unwrap_or_else(|| {
        Line::from(match run.parts.read() {
            Some(parts) => bar::phases(t, parts, bar_cells),
            None => bar::bar(t, None, bar_cells),
        })
    }));
    cells.push(written(cx, row, run));
    if !compact {
        cells.push(reused(cx, run));
    }
    if cx.width == Width::Wide {
        cells.extend(wide(cx, row, run));
    }
    cells
}

/// A time of at most 9 columns. One after today keeps its date and loses its time.
fn brief(cx: &Cx<'_>, ms: i64) -> String {
    let when = cx.facts.time.when(ms);
    match fmt::cells(&when) {
        0..=9 => when,
        _ => cx.facts.time.short(ms),
    }
}

/// Sign and word, and `!` when files changed while it ran.
fn result(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    let t = cx.theme;
    let (sign, word, role) = outcome(&run.result);
    let mut line = Line::from(t.span(role, format!("{sign} {word}")));
    if run.edited.is_some() {
        // The longest word leaves one column for the mark.
        let gap = if line.width() > 8 { "" } else { " " };
        line.push_span(Span::raw(gap));
        line.push_span(t.span(Role::Warn, "!"));
    }
    line
}

/// The time, and a column for the mark of a slow run, so the digits stay under each other.
fn whole(cx: &Cx<'_>, row: &Row, run: &CommandRun, compact: bool) -> Line<'static> {
    let t = cx.theme;
    let Some(ms) = run.whole_ms else {
        return Line::from(t.span(Role::Dim, format!("{UNKNOWN} ")));
    };
    let gap = if compact { "" } else { " " };
    Line::from(vec![
        Span::raw(format!("{}{gap}", fmt::took(ms))),
        match say::usual::marked(run, row.usual_ms) {
            true => t.span(Role::Warn, "▲"),
            false => Span::raw(" "),
        },
    ])
}

/// What it wrote. Nothing that could write makes it `—`, not 0.
fn written(cx: &Cx<'_>, row: &Row, run: &CommandRun) -> Line<'static> {
    match () {
        () if nothing_ran(run) => Line::from(dash(cx.theme)),
        () if run.targets.is_empty() || row.written.unknown() => unknown(cx),
        () => Line::raw(row.written.show(fmt::disk)),
    }
}

/// No target ran, and that is known.
fn nothing_ran(run: &CommandRun) -> bool {
    let untold = silent(run).is_some_and(|s| s != Silent::BeforeWork);
    run.targets.is_empty() && run.whole_ms.is_some() && !untold
}

fn reused(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    match run_reused(run) {
        // An older fastgate kept no reused target, so "0 of 1" would be a guess.
        _ if run.whole_ms.is_none() => unknown(cx),
        Some((reused, all)) => Line::raw(format!("{reused} of {all}")),
        None => Line::from(dash(cx.theme)),
    }
}

/// What only the widest table shows: threads kept busy, most memory, the usual time.
fn wide(cx: &Cx<'_>, row: &Row, run: &CommandRun) -> [Line<'static>; 3] {
    let none = nothing_ran(run);
    let or_unknown = |text: Option<String>| match text {
        _ if none => Line::from(dash(cx.theme)),
        Some(text) => Line::raw(text),
        None => unknown(cx),
    };
    [
        or_unknown(facts::threads(run).cell(fmt::threads)),
        or_unknown(facts::peak(run).map(|(bytes, _)| fmt::gib(bytes))),
        match row.usual_ms {
            Some(ms) => Line::raw(fmt::took(ms)),
            None => Line::from(dash(cx.theme)),
        },
    ]
}

fn unknown(cx: &Cx<'_>) -> Line<'static> {
    Line::from(cx.theme.span(Role::Dim, UNKNOWN))
}

/// `3 of 60: api item 2 has its price   api.rs:118`. `None`: the bar says more.
fn instead(cx: &Cx<'_>, run: &CommandRun, cells: u16) -> Option<Line<'static>> {
    if silent(run).is_some() {
        return Some(Line::from(lane::untold(cx.theme, run.parts.read(), cells)));
    }
    let first = fault::first_failure(run)?;
    let mut what = Line::raw(say::cause::of(first));
    if let Some(much) = much(run, first).filter(|_| cells >= COUNTED) {
        what.spans.insert(0, Span::raw(format!("{much}: ")));
    }
    let place = first.location.as_deref().filter(|_| cells >= PLACED);
    let Some(place) = place.map(say::cause::place) else {
        return Some(cut(what, cells));
    };
    // The folders say the least, and the detail has them.
    let file = place.rsplit(['/', '\\']).next().unwrap_or(place);
    let file = say::tail(file, usize::from(cells / 3));
    Some(ends(
        what,
        Line::from(cx.theme.span(Role::Dim, file)),
        cells,
    ))
}

/// How many tests failed and of how many, or the target that failed as a whole when the row does
/// not name it already.
fn much(run: &CommandRun, first: &CommandFailure) -> Option<String> {
    Some(match fault::tests_failed(run) {
        (0, _) if first.target == run_name(run) => return None,
        (0, _) => first.target.clone(),
        (failed, Some(all)) => format!("{} of {}", fmt::number(failed), fmt::number(all)),
        (failed, None) => fmt::count(failed, "test", "tests"),
    })
}
