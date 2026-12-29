//! The selected cause: what failed and its kind, why in its whole message as a block of code with
//! the values it compared, where it lies, how it stands in each worktree, how often it was met and
//! since when, the runs that met it first and last with their versions, the other tests that met it, its log, and the command that runs it again in a block
//! of its own. The least needed parts give way first in a short box.

use super::row::Row;
use super::table::first;
use crate::cx::Cx;
use crate::fmt;
use crate::model::causes::state;
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::details::{self, Part, code, fitted, heading, shown_by};
use crate::widgets::{cut, label, told, told_in, under};
use fastgate_diag::cause::Read;
use fastgate_status::{CommandRun, FailureCause};
use ratatui::text::{Line, Span};

/// The column of the names.
const NAME: u16 = 10;
/// From this many rows on, a named line may take more than one line.
const ROOMY: usize = 8;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let (t, newest, rows) = (cx.theme, row.cause.newest(), usize::from(room.rows));
    let read = say::cause::cause(newest);
    // A short box keeps what failed, why and the command, without headings or the kind.
    let short = !room.scrolls() && rows < ROOMY;
    let failed = failed(cx, row, &read, room, short);
    let again = Copied::cause(newest).block_in(cx, "Run it again", room);
    // A box that scrolls has the whole message; a short one keeps the rows the command needs.
    let most = match room.scrolls() {
        true => usize::MAX,
        false => rows
            .saturating_sub(failed.len() + again.len() + usize::from(!short))
            .max(1),
    };
    let width = room.width.saturating_sub(NAME);
    let (tests, all) = tests(t, row);
    let few = if room.scrolls() { usize::MAX } else { 2 };
    let tests = some_of(t, tests, (all, ("more test", "more tests")), (width, few));
    // That only some of its tests passed since says more than where in the file it failed.
    let some_passed = row.places.iter().any(|place| place.some_passed.is_some());
    let parts: Vec<Part> = vec![
        (0, failed),
        (0, why(t, &read, (room.width, most), !short)),
        (if some_passed { 2 } else { 1 }, place(cx, row, room)),
        (1, worktrees(cx, row, few, room)),
        (2, told(t, "Met", &met(cx, row), room.width, NAME)),
        (2, runs(t, row)),
        (3, under(t, ("Also in", NAME), tests)),
        (4, log(cx, newest, room)),
        (0, again),
        (3, open(cx, row, room.width)),
    ];
    Detail::details(stands(cx, row), fitted(parts, rows))
}

/// The newest run that met it, while the document lists it.
pub(super) fn newest_run<'a>(cx: &Cx<'a>, row: &Row) -> Option<&'a CommandRun> {
    let id = &row.cause.newest().last_command;
    let runs = cx.commands().ok()?.runs.iter();
    runs.into_iter().find(|run| run.id == *id)
}

/// `Open the run`, and under it the run: when, what ran and where, with its button.
fn open(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let names = &cx.facts.names;
    let said = newest_run(cx, row).map(|run| {
        let when = crate::say::moment(&cx.facts.time, run.started_ms);
        let (project, worktree) = (names.project(&run.project), names.worktree(&run.worktree));
        let what = crate::model::runs::run_name(run);
        format!("{when}: {project} · {what} in {worktree}")
    });
    let to = said
        .as_deref()
        .ok_or("Its newest run is not among the runs listed.");
    details::link(cx.theme, "Open the run", to, width)
}

/// How it stands now, with its sign, as the list's first column says it.
fn stands(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let (sign, word, role) = state(row.cause.now());
    Line::from(cx.theme.span(role, format!("{sign} {word}")))
}

/// What failed: the test's whole name, and the kind of failure in a word or two.
fn failed(cx: &Cx<'_>, row: &Row, read: &Read, room: Room, short: bool) -> Vec<Line<'static>> {
    let t = cx.theme;
    let test = row.cause.newest().cases.first();
    let mut lines = test.map_or_else(Vec::new, |test| said(cx, ("Test", test), room, 2));
    // In a short box the list's kind column says it.
    if !short || lines.is_empty() {
        let kind = Span::styled(read.kind.word(), t.bold());
        lines.push(label(t, "Kind", NAME, vec![kind]));
    }
    lines
}

/// Why it failed, under a heading: its whole message as a block of code, laid out by the shared
/// reader, in at most `most` lines, then the values it compared.
fn why(t: &Theme, read: &Read, (width, most): (u16, usize), headed: bool) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = headed
        .then(|| heading(t, "Why", width))
        .into_iter()
        .collect();
    if read.message.iter().all(|l| l.trim().is_empty()) {
        lines.push(Line::from(t.span(Role::Dim, "No reason was kept.")));
        return lines;
    }
    let shown = ("more line", "more lines");
    let message = code(t, &read.message, width);
    lines.extend(some(t, message, (shown, width, most)));
    if let Some(sides) = &read.sides {
        let inner = width.saturating_sub(NAME);
        let compared = say::failure::compared(t, sides, inner);
        lines.extend(under(
            t,
            ("Compared", NAME),
            some(t, compared, (shown, inner, most)),
        ));
    }
    lines
}

/// The log that the newest run that met it kept.
fn log(cx: &Cx<'_>, newest: &FailureCause, room: Room) -> Vec<Line<'static>> {
    let t = cx.theme;
    let width = usize::from(room.width.saturating_sub(NAME));
    let path = newest.log.as_ref().map(|log| cx.facts.names.path(log));
    let path = path.map(|path| Span::raw(say::tail(&path, width)));
    let path = path.unwrap_or_else(|| t.span(Role::Dim, "none was kept"));
    vec![label(t, "Log", NAME, vec![path])]
}

/// A named line, over at most `most` lines where the detail has rows to spare or stands beside a
/// narrow list. Under the list, with few rows, it keeps to one line so the lines after it show.
fn said(cx: &Cx<'_>, (name, text): (&str, &str), room: Room, most: usize) -> Vec<Line<'static>> {
    let spare = cx.narrow() || usize::from(room.rows) >= ROOMY;
    let (most, width) = (if spare { most } else { 1 }, room.width);
    match most {
        1 => vec![label(
            cx.theme,
            name,
            NAME,
            vec![Span::raw(text.to_owned())],
        )],
        most => told_in(cx.theme, (name, text), (width, NAME), most),
    }
}

/// At most `rows` of these lines. The last one says how many more there are.
fn some(
    t: &Theme,
    lines: Vec<Line<'static>>,
    (what, width, rows): ((&str, &str), u16, usize),
) -> Vec<Line<'static>> {
    let all = lines.len();
    some_of(t, lines, (all, what), (width, rows))
}

/// As [`some`], out of `all`, which can be more than the lines given.
fn some_of(
    t: &Theme,
    mut lines: Vec<Line<'static>>,
    (all, (one, many)): (usize, (&str, &str)),
    (width, rows): (u16, usize),
) -> Vec<Line<'static>> {
    lines.truncate(rows);
    let more = all.saturating_sub(lines.len());
    if let Some(last) = lines.last_mut().filter(|_| more > 0) {
        let more = format!(" and {}", fmt::count(more as u64, one, many));
        let room = usize::from(width).saturating_sub(fmt::cells(&more));
        *last = cut(std::mem::take(last), u16::try_from(room).unwrap_or(width));
        last.push_span(t.span(Role::Dim, more));
    }
    lines
}

/// `in 4 runs, first 13:12 at 90ad7f1`, or `once`.
fn met(cx: &Cx<'_>, row: &Row) -> String {
    let (runs, exact) = row.cause.runs();
    let least = if exact { "" } else { "at least " };
    if (runs, exact) == (1, true) {
        // The time of a cause that was met once stands beside its worktree.
        return "once".to_owned();
    }
    let since = format!(
        "in {least}{}, first {}",
        fmt::count(u64::from(runs), "run", "runs"),
        first(cx, row)
    );
    let commit = row.cause.earliest().first_commit.as_deref();
    commit.map_or_else(
        || since.clone(),
        |id| format!("{since} at {}", say::commit(id)),
    )
}

/// The runs that met it first and last, each with its version. One run is both.
fn runs(t: &Theme, row: &Row) -> Vec<Line<'static>> {
    let last = row.cause.newest().last.as_ref();
    let mut lines = Vec::new();
    if row.cause.runs() != (1, true) {
        let first = row.cause.earliest().first.as_ref();
        lines.push(label(t, "First run", NAME, shown_by(t, first, false)));
    }
    lines.push(label(t, "Last run", NAME, shown_by(t, last, true)));
    lines
}

/// The file and line, and the targets that met it there. Where they do not fit on one line, the
/// file's leading folders give way first, then the other targets, so the file, its line and the
/// target's name stay: on two lines where there is room for them, else on one.
fn place(cx: &Cx<'_>, row: &Row, room: Room) -> Vec<Line<'static>> {
    let t = cx.theme;
    let width = usize::from(room.width.saturating_sub(NAME));
    let targets: Vec<String> = std::iter::once(say::list(&row.cause.targets()))
        .chain(row.targets())
        .collect();
    let Some(at) = row.cause.newest().location.as_deref() else {
        return vec![label(
            t,
            "Where",
            NAME,
            vec![Span::raw(say::fitting(&targets, width))],
        )];
    };
    let whole = format!("{at} · {}", targets[0]);
    if fmt::cells(&whole) <= width {
        return vec![label(t, "Where", NAME, vec![Span::raw(whole)])];
    }
    let target = say::fitting(&targets, width);
    if cx.narrow() || usize::from(room.rows) >= ROOMY {
        let lines = [say::tail(at, width), target].map(Line::raw);
        return under(t, ("Where", NAME), lines.into());
    }
    let target = say::fitting(&targets, width / 2);
    let room = width.saturating_sub(fmt::cells(&target) + 3);
    let line = format!("{} · {target}", say::tail(at, room));
    vec![label(t, "Where", NAME, vec![Span::raw(line)])]
}

/// How it stands in each worktree, and how many more there are.
fn worktrees(cx: &Cx<'_>, row: &Row, most: usize, room: Room) -> Vec<Line<'static>> {
    let (t, time) = (cx.theme, &cx.facts.time);
    let mut lines = Vec::new();
    for place in row.places.iter().take(most) {
        let name = cx.facts.names.worktree(&place.at.worktree);
        let name = fmt::fit(&name, usize::from(NAME) - 2);
        let stood = say::cause::stood(time, &place.at);
        lines.extend(said(cx, (&name, &stood), room, 3));
        if let Some(ms) = place.some_passed {
            let when = time.when(ms);
            let text = format!("Some tests passed since ({when}), but no full run has.");
            lines.extend(said(cx, ("", &text), room, 3));
        }
    }
    let more = row.places.len().saturating_sub(most);
    if let Some(last) = lines.last_mut().filter(|_| more > 0) {
        let more = fmt::count(more as u64, "more worktree", "more worktrees");
        last.push_span(t.span(Role::Dim, format!("  + {more}")));
    }
    lines
}

/// The tests after the first, which the detail names on its own line, one in each line, and how
/// many there are. The document names the first few.
fn tests(t: &Theme, row: &Row) -> (Vec<Line<'static>>, usize) {
    let names = row.cause.parts.iter().flat_map(|p| &p.cases).skip(1);
    let names: Vec<_> = names.map(|name| Line::raw(name.clone())).collect();
    let all = row.cause.tests() as usize;
    if row.cause.newest().cases.is_empty() && all > 0 {
        let text = format!("{}, without names", fmt::count(all as u64, "test", "tests"));
        return (vec![Line::from(t.span(Role::Dim, text))], 1);
    }
    let all = all.saturating_sub(1).max(names.len());
    (names, all)
}
