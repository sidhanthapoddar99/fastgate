//! The rows of the table: what one command is called, its columns at each width, and its cells.

use crate::copy::same_worktree;
use crate::cx::{Cx, Width};
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{
    Silent, outcome, run_in_range, run_name, run_reused, run_usual, run_written, silent,
};
use crate::model::spent;
use crate::model::sum::Sum;
use crate::pages::opened::timeline::lane;
use crate::pages::opened::{facts, fault};
use crate::pages::recent::cells::{TIME_AND_MARK, WHOLE, last};
use crate::pages::{Column, Drawn, Item, RowKey, Size, Val};
use crate::say::{self, starter};
use crate::theme::Role;
use crate::widgets::{bar, dash, label};
use fastgate_status::{CommandFailure, CommandRun};
use ratatui::text::{Line, Span};
use std::path::Path;

/// What is worked out once for each document.
pub(super) struct Row {
    /// Its place among the runs of the document.
    pub(super) at: usize,
    pub(super) started_ms: i64,
    pub(super) name: String,
    pub(super) usual_ms: Option<u64>,
    pub(super) written: Sum,
}

/// Whether the project and the days the view shows have this run.
pub(super) fn shows(cx: &Cx<'_>, run: &CommandRun) -> bool {
    cx.shows_run(run) && run_in_range(cx, run)
}

/// The rows of `runs`, those the scope shows when `filter`: the store already chose a window's.
pub(super) fn rows(cx: &Cx<'_>, runs: &[CommandRun], filter: bool) -> Vec<(Item, Row)> {
    let shown = runs.iter().enumerate();
    shown
        .filter(|(_, run)| !filter || shows(cx, run))
        .map(|(at, run)| {
            let (name, written) = (run_name(run), run_written(run));
            let item = item(cx, run, &name, &written);
            let row = Row {
                at,
                started_ms: run.started_ms,
                name,
                usual_ms: run_usual(run, cx),
                written,
            };
            (item, row)
        })
        .collect()
}

/// The words the row of a run is found by.
pub(super) fn find(cx: &Cx<'_>, run: &CommandRun, name: &str) -> String {
    let (_, result, _) = outcome(&run.result);
    let here = same_worktree(Path::new(&run.worktree), &cx.doc.folder);
    let worktree = cx.facts.names.worktree(&run.worktree);
    let mut find = vec![name, &worktree, result, &run.command];
    find.extend(run.targets.iter().map(|t| t.target.as_str()));
    find.extend(run.reused.iter().map(|t| t.target.as_str()));
    find.extend(run.failures.iter().map(|f| f.target.as_str()));
    find.extend(run.commit.as_deref());
    find.extend(run.filter.as_deref());
    find.extend(here.then_some("here"));
    find.push(run.started_by.label());
    find.join(" ").to_lowercase()
}

fn item(cx: &Cx<'_>, run: &CommandRun, name: &str, written: &Sum) -> Item {
    let none = run.targets.is_empty() || written.unknown();
    Item {
        key: RowKey(format!("run:{}", run.id)),
        group: super::ENDED,
        find: find(cx, run, name),
        vals: vals(
            (run.started_ms, run.whole_ms),
            (!none).then_some(written.known),
        ),
    }
}

/// What a row is sorted by: when it started, its time and what it wrote.
pub(super) fn vals((started_ms, took_ms): (i64, u64), wrote: Option<u64>) -> Vec<Val> {
    vec![
        Val::Num(u64::try_from(started_ms).unwrap_or(0)),
        Val::Num(took_ms),
        wrote.map_or(Val::Missing, Val::Num),
    ]
}

/// Which columns the list has room for, from the most to the fewest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Set {
    /// Every column, with the threads, the memory and the usual time.
    Wide,
    Full,
    /// The core columns: when, the result, the names, the worktree, the time and its bar. The
    /// detail says who started it, what it wrote and what it reused.
    Core,
    /// The core columns without the bar, which goes before any of them. The detail draws it.
    Bare,
    /// What ran, the result's sign and a time. What it leaves out, the detail says.
    Few,
}

/// What the column of the bars is called. Where they are long, its head explains their colours.
pub(super) const BARS: &str = "Where the time went";
/// The same where the bars are short.
const SPLIT: &str = "Split";

/// The cells a bar needs to say anything.
const BAR: u16 = 9;

/// The most columns the list holds with `BAR` cells left for the bar. Wide sets wait for a wide
/// terminal, so a list beside its detail never takes them. `old`: some rows are over a week old,
/// and their date alone would make two of one day look the same.
pub(super) fn set(cx: &Cx<'_>, old: bool) -> Set {
    if cx.narrow() {
        return Set::Few;
    }
    let fits = |set| needs(&of(set, old), cx.list) <= cx.list;
    let candidates = [Set::Wide, Set::Full, Set::Core, Set::Bare];
    let allowed = |set: &Set| *set != Set::Wide || cx.width == Width::Wide;
    candidates
        .into_iter()
        .filter(allowed)
        .find(|s| fits(*s))
        .unwrap_or(Set::Few)
}

/// The cells of the fixed columns, the frame's gap between two, and `BAR` for the one that takes
/// the rest, in a list of `list` cells.
fn needs(columns: &[Column], list: u16) -> u16 {
    let fixed: u16 = columns
        .iter()
        .map(|c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => BAR,
        })
        .sum();
    let gaps = u16::try_from(columns.len().saturating_sub(1)).unwrap_or(u16::MAX);
    fixed + gaps * crate::shell::layout::gap(list)
}

/// The cells inside its box the list needs for its core columns, bar included: the detail stands
/// beside the list only where the list keeps them.
pub(super) fn least() -> u16 {
    let core = of(Set::Core, false);
    // The gap between columns grows with the list, so ask again at the width first found.
    needs(&core, needs(&core, 0))
}

pub(super) fn columns(cx: &Cx<'_>, old: bool) -> Vec<Column> {
    let mut columns = of(set(cx, old), old);
    let bar = crate::shell::layout::widths(&columns, cx.list);
    for (column, cells) in columns.iter_mut().zip(bar).filter(|(c, _)| c.bars) {
        if usize::from(cells) < fmt::cells(BARS) {
            column.head = SPLIT.into();
        }
    }
    columns
}

/// The columns of what runs and waits: those of the runs that ended up to the time, so the two
/// boxes stand under each other, and then how each row stands.
pub(super) fn live_columns(cx: &Cx<'_>, old: bool) -> Vec<Column> {
    let mut columns = of(set(cx, old), old);
    let time = |c: &Column| c.name == TIME_AND_MARK || c.name == WHOLE;
    let after = columns.iter().position(time).map_or(0, |at| at + 1);
    columns.truncate(after);
    // Where the names have the rest, the detail says how it stands.
    if columns.iter().all(|c| c.size != Size::Rest) {
        columns.push(last(true));
    }
    columns
}

fn of(set: Set, old: bool) -> Vec<Column> {
    match set {
        Set::Few => vec![
            // A run older than a week keeps its date and its time.
            Column::left("Started", if old { 12 } else { 9 }),
            Column::left("", 2),
            Column::rest("What ran"),
            Column::right(TIME_AND_MARK, 8),
        ],
        Set::Core | Set::Bare => {
            let bare = set == Set::Bare;
            let mut columns = vec![
                Column::left("Started", if old { 12 } else { 9 }),
                Column::left("Result", 10),
                match bare {
                    true => Column::rest("What ran"),
                    false => Column::left("What ran", 10),
                },
                Column::left("Worktree", 8),
                // One for the mark of a slow run.
                Column::right(TIME_AND_MARK, 8),
            ];
            if !bare {
                columns.push(Column::rest(BARS).of_bars());
            }
            columns
        }
        Set::Full | Set::Wide => full(set == Set::Wide, old),
    }
}

fn full(wide: bool, old: bool) -> Vec<Column> {
    let name = |cells: u16| if wide { cells + 2 } else { cells };
    let mut columns = vec![
        Column::left("Started", if old { 12 } else { 9 }),
        Column::left("Result", 10),
        Column::left("What ran", name(10)),
        Column::left("Worktree", name(8)),
        Column::left("By", starter::CELLS),
        if wide {
            Column::right(WHOLE, 12)
        } else {
            // One for the mark of a slow run.
            Column::right(TIME_AND_MARK, 8)
        },
        Column::rest(BARS).of_bars(),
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

/// One line for each of the columns the list drew.
pub(super) fn cells(
    cx: &Cx<'_>,
    row: &Row,
    run: &CommandRun,
    drawn: Drawn<'_>,
) -> Vec<Line<'static>> {
    let (t, names) = (cx.theme, &cx.facts.names);
    drawn.row(|name, width| match name {
        "Started" if width < 12 => Line::raw(brief(cx, run.started_ms)),
        "Started" => Line::raw(say::moment(&cx.facts.time, run.started_ms)),
        "" => {
            let (sign, _, role) = outcome(&run.result);
            let edited = run.edited.is_some().then(|| t.span(Role::Warn, "!"));
            Line::from_iter(std::iter::once(t.span(role, sign)).chain(edited))
        }
        "Result" => result(cx, run),
        "What ran" => Line::raw(row.name.clone()),
        "Worktree" => Line::raw(names.worktree(&run.worktree)),
        "By" => starter::cell(t, &run.started_by),
        TIME_AND_MARK => whole(cx, row, run, ""),
        WHOLE => whole(cx, row, run, " "),
        "Wrote" => written(cx, row, run),
        "Reused" => reused(cx, run),
        "Threads" => known(cx, run, spent::busy_run(run).cell(fmt::threads)),
        "Memory" => known(cx, run, facts::peak(run).map(|(bytes, _)| fmt::gib(bytes))),
        "Usual" => {
            let usual = row.usual_ms.map(fmt::took);
            usual.map_or_else(|| Line::from(dash(t)), Line::raw)
        }
        _ => went(cx, run, width),
    })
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

/// The time, and after `gap` a column for the mark of a slow run, so the digits stay under each
/// other.
fn whole(cx: &Cx<'_>, row: &Row, run: &CommandRun, gap: &str) -> Line<'static> {
    let t = cx.theme;
    Line::from(vec![
        Span::raw(format!("{}{gap}", fmt::took(run.whole_ms))),
        match say::usual::marked(run, row.usual_ms) {
            true => t.span(Role::Warn, "▲"),
            false => Span::raw(" "),
        },
    ])
}

/// What the list's `set` leaves to the detail: how it ended, where its time went, what it wrote
/// and what it reused. The full sets leave nothing.
pub(super) fn told(
    cx: &Cx<'_>,
    row: &Row,
    run: &CommandRun,
    (set, width): (Set, u16),
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let name = super::detail::NAME;
    if matches!(set, Set::Wide | Set::Full) {
        return Vec::new();
    }
    let mut lines = Vec::new();
    // The part that says why a run did not pass names its result.
    if set == Set::Few && !crate::pages::ran::is_told(run) {
        lines.push(label(t, "Result", name, result(cx, run).spans));
    }
    if set == Set::Core {
        lines.push(label(t, "Wrote", name, written(cx, row, run).spans));
        return lines;
    }
    let bar = went(cx, run, width.saturating_sub(name));
    lines.push(label(t, "Time went", name, bar.spans));
    if run.parts.read().is_some() && silent(run).is_none() {
        lines.extend(
            legend(cx, width.saturating_sub(name))
                .into_iter()
                .map(|l| label(t, "", name, l.spans)),
        );
    }
    lines.push(label(t, "Wrote", name, written(cx, row, run).spans));
    lines
}

/// The signs of the bar and their words, in as many lines as `width` needs.
pub(super) fn legend(cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = vec![Line::default()];
    for phase in crate::theme::Phase::ALL {
        let words = format!(" {}", phase.words());
        let wide = fmt::cells(phase.glyph()) + fmt::cells(&words) + 2;
        let line = lines.last_mut().expect("one line at least");
        if !line.spans.is_empty() && line.width() + wide > usize::from(width) {
            lines.push(Line::default());
        }
        let line = lines.last_mut().expect("one line at least");
        if !line.spans.is_empty() {
            line.push_span(Span::raw("  "));
        }
        line.push_span(Span::styled(t.fill(phase), t.phase(phase)));
        line.push_span(t.span(Role::Dim, words));
    }
    lines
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
    run.targets.is_empty() && !untold
}

fn reused(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    match run_reused(run) {
        Some((reused, all)) => Line::raw(format!("{reused} of {all}")),
        None => Line::from(dash(cx.theme)),
    }
}

/// What was measured of what ran.
fn known(cx: &Cx<'_>, run: &CommandRun, measured: Option<String>) -> Line<'static> {
    match measured {
        _ if nothing_ran(run) => Line::from(dash(cx.theme)),
        Some(text) => Line::raw(text),
        None => unknown(cx),
    }
}

fn unknown(cx: &Cx<'_>) -> Line<'static> {
    Line::from(cx.theme.span(Role::Dim, UNKNOWN))
}

/// Where the time went: the bar of its phases, and for a run that failed a mark at its end that
/// says how much failed and where, `✗ 3 of 60 api.rs:118`. The bar gives the mark at most half
/// of its cells, and the mark gives way from its file to its sign alone. The detail and the run's
/// page say what failed.
fn went(cx: &Cx<'_>, run: &CommandRun, cells: u16) -> Line<'static> {
    let t = cx.theme;
    if silent(run).is_some() {
        return Line::from(lane::untold(t, run.parts.read(), cells));
    }
    let mark = fault::first_failure(run).map(|first| failed(cx, run, first, cells / 2));
    let mark = mark.filter(|mark| mark.width() > 0).unwrap_or_default();
    let room = cells.saturating_sub(u16::try_from(mark.width()).unwrap_or(cells));
    let mut line = Line::from(match run.parts.read() {
        Some(parts) => bar::phases(t, parts, room),
        None => bar::bar(t, None, room),
    });
    line.extend(mark.spans);
    line
}

/// ` ✗ 3 of 60 api.rs:118`, as much of it as fits in `room` cells.
fn failed(cx: &Cx<'_>, run: &CommandRun, first: &CommandFailure, room: u16) -> Line<'static> {
    let t = cx.theme;
    let (sign, _, role) = outcome(&first.status);
    let much = much(run, first).map(|much| format!(" {much}"));
    // The folders say the least, and the detail has them.
    let place = first.location.as_deref().map(say::cause::place);
    let file = place.map(|place| place.rsplit(['/', '\\']).next().unwrap_or(place));
    let marks = [
        (much.clone(), file.map(|file| format!(" {file}"))),
        (much, None),
        (None, None),
    ];
    let room = usize::from(room);
    let fits = marks.into_iter().find_map(|(much, file)| {
        let mut line = Line::from(t.span(role, format!(" {sign}{}", much.unwrap_or_default())));
        line.extend(file.map(|file| t.span(Role::Dim, file)));
        (line.width() <= room).then_some(line)
    });
    fits.unwrap_or_default()
}

/// How many tests failed and of how many, or the target that failed as a whole when the row does
/// not name it already.
fn much(run: &CommandRun, first: &CommandFailure) -> Option<String> {
    Some(match fault::tests_failed(run) {
        (0, _) if first.target == run_name(run) => return None,
        (0, _) => match fault::script(run, first) {
            Some(script) => script.name,
            None => first.target.clone(),
        },
        (failed, Some(all)) => format!("{} of {}", fmt::number(failed), fmt::number(all)),
        (failed, None) => fmt::count(failed, "test", "tests"),
    })
}
