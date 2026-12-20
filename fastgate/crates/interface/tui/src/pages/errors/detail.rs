//! The selected cause: how often it was met and since when, its test, where it lies, how it
//! stands in each worktree, its message as a block of code, the values it compared, the other
//! tests that met it, and the command that runs them again in a block of its own.

use super::row::Row;
use super::table::first;
use crate::cx::Cx;
use crate::fmt;
use crate::model::causes::state;
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::{cut, label, told_in, under};
use fastgate_diag::cause::Read;
use fastgate_status::FailureCause;
use ratatui::text::{Line, Span};

/// The column of the names.
const NAME: u16 = 10;
/// From this many rows on, the log and the other worktrees have their lines too.
const ROOMY: usize = 8;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let (t, newest, rows) = (cx.theme, row.cause.newest(), usize::from(room.rows));
    let read = say::cause::cause(newest);
    let title = say::cause::said(&read);
    let title = title.unwrap_or_else(|| "No reason was kept".into());
    let free = usize::from(room.width).saturating_sub(fmt::cells(&title) + 2);
    let right = met(cx, row, free);
    // A title too long for the top edge is cut there, so the message then stands whole below.
    let whole = fmt::cells(&right) <= free && read.whole();
    let width = room.width.saturating_sub(NAME);
    let foot = foot(cx, newest, room);
    let mut lines = head(cx, row, room, foot.len());
    // The message, the values it compared and the other tests share what the rest leaves.
    let left = rows.saturating_sub(lines.len() + foot.len());
    let (tests, all) = tests(t, row);
    let kept = tests.len().min((left / 3).max(1));
    lines.extend(body(t, &read, whole, (width, left.saturating_sub(kept))));
    let left = rows.saturating_sub(lines.len() + foot.len());
    let tests = some_of(t, tests, (all, ("more test", "more tests")), (width, left));
    lines.extend(named(t, "Also in", tests));
    lines.extend(foot);
    Detail::new(cx, title, right, lines)
}

/// How it stands now, its test, where it lies and how it stands in each worktree, in the rows
/// that `foot` lines leave. Where it lies gives way first, then its test, because how it stands
/// is what the row is about.
fn head(cx: &Cx<'_>, row: &Row, room: Room, foot: usize) -> Vec<Line<'static>> {
    let (newest, rows) = (row.cause.newest(), usize::from(room.rows));
    let mut lines = now(cx, row, room);
    let test = newest.cases.first();
    let mut test = test.map_or_else(Vec::new, |test| said(cx, ("Test", test), room, 2));
    let mut at = place(cx, row, room);
    let stands = worktrees(cx, row, if rows >= ROOMY { 4 } else { 1 }, room);
    let needs = |extra: usize| lines.len() + stands.len() + foot + extra;
    if needs(test.len() + at.len()) > rows {
        at.clear();
    }
    if needs(test.len()) > rows {
        test.clear();
    }
    lines.extend(test);
    lines.extend(at);
    lines.extend(stands);
    lines.truncate(rows.saturating_sub(foot));
    lines
}

/// The message as a block of code unless the title holds it whole, then the values it compared,
/// in at most `rows` lines.
fn body(t: &Theme, read: &Read, whole: bool, (width, rows): (u16, usize)) -> Vec<Line<'static>> {
    let shown = ("more line", "more lines");
    let mut lines = Vec::new();
    if !whole {
        let message = say::failure::block(t, &read.message, width);
        lines.extend(named(t, "Message", some(t, message, (shown, width, rows))));
    }
    if let Some(sides) = &read.sides {
        let compared = say::failure::compared(t, sides, width);
        let left = rows.saturating_sub(lines.len());
        lines.extend(named(
            t,
            "Compared",
            some(t, compared, (shown, width, left)),
        ));
    }
    lines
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

/// How it stands now in words, where the list shows it only as a sign and the detail has rows to
/// spare, or stands beside the list.
fn now(cx: &Cx<'_>, row: &Row, room: Room) -> Vec<Line<'static>> {
    let spare = cx.narrow() || usize::from(room.rows) >= ROOMY;
    if !super::table::signs(cx) || !spare {
        return Vec::new();
    }
    let (sign, word, role) = state(row.cause.now());
    vec![label(
        cx.theme,
        "Now",
        NAME,
        vec![cx.theme.span(role, format!("{sign} {word}"))],
    )]
}

/// The log, where there is room for it, and the command.
fn foot(cx: &Cx<'_>, newest: &FailureCause, room: Room) -> Vec<Line<'static>> {
    let t = cx.theme;
    let width = usize::from(room.width.saturating_sub(NAME));
    let path = newest.log.as_ref().map(|log| cx.facts.names.path(log));
    let path = path.map(|path| Span::raw(say::tail(&path, width)));
    let path = path.unwrap_or_else(|| t.span(Role::Dim, "none was kept"));
    let log = label(t, "Log", NAME, vec![path]);
    let log = (usize::from(room.rows) >= ROOMY).then_some(log);
    let command = Copied::cause(newest).lines(cx, ("Run it", NAME), room.width);
    // The command stands as a block of its own, apart from what the run said, where there is room.
    let apart = (usize::from(room.rows) >= ROOMY).then(Line::default);
    log.into_iter().chain(apart).chain(command).collect()
}

/// A part over several lines, named at its first.
fn named(t: &Theme, name: &str, values: Vec<Line<'static>>) -> Vec<Line<'static>> {
    let names = std::iter::once(name).chain(std::iter::repeat(""));
    let lines = names.zip(values);
    lines
        .map(|(name, value)| label(t, name, NAME, value.spans))
        .collect()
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

/// `met in 4 runs, first 13:12 at 90ad7f1`, in fewer words when the title needs the room.
fn met(cx: &Cx<'_>, row: &Row, room: usize) -> String {
    let (runs, exact) = row.cause.runs();
    let least = if exact { "" } else { "at least " };
    let short = match (runs, exact) {
        (1, true) => "met once".to_owned(),
        _ => format!(
            "met in {least}{}",
            fmt::count(u64::from(runs), "run", "runs")
        ),
    };
    // The time of a cause that was met once stands beside its worktree.
    let since = match (runs, exact) {
        (1, true) => short.clone(),
        _ => format!("{short}, first {}", first(cx, row)),
    };
    let commit = row.cause.earliest().first_commit.as_deref();
    let whole = commit.map(|id| format!("{since} at {}", say::commit(id)));
    let least = fmt::cells(&short);
    let texts: Vec<String> = whole.into_iter().chain([since, short]).collect();
    say::fitting(&texts, room.max(least))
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
