//! The selected cause: how often it was met and since when, where it lies, how it stands in each
//! worktree, what it says, the tests that met it, and the command that runs them again.

use super::row::Row;
use super::table::first;
use crate::cx::Cx;
use crate::fmt;
use crate::model::causes::state;
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::{cut, label, told_in, wrapped};
use fastgate_status::FailureCause;
use ratatui::text::{Line, Span};

/// The column of the names.
const NAME: u16 = 10;
/// From this many rows on, the log and the other worktrees have their lines too.
const ROOMY: usize = 8;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let (t, newest, rows) = (cx.theme, row.cause.newest(), usize::from(room.rows));
    let title = say::cause::line(&newest.cause);
    let title = title.unwrap_or_else(|| "No reason was kept".into());
    let free = usize::from(room.width).saturating_sub(fmt::cells(&title) + 2);
    let right = met(cx, row, free);
    let whole = fmt::cells(&right) <= free && say::cause::is_whole(&newest.cause);
    let width = room.width.saturating_sub(NAME);

    let mut lines = now(cx, row);
    let at = said(cx, ("In", &place(row)), room, 2);
    let stands = worktrees(cx, row, if rows >= ROOMY { 4 } else { 1 }, room);
    let foot = foot(cx, newest, room);
    // Where the cause lies gives way first, because how it stands is what the row is about.
    if lines.len() + at.len() + stands.len() + foot.len() <= rows {
        lines.extend(at);
    }
    lines.extend(stands);

    lines.truncate(rows.saturating_sub(foot.len()));
    // The cause's words and its tests share what the rest leaves.
    let left = rows.saturating_sub(lines.len() + foot.len());
    let (tests, all) = tests(t, row);
    let kept = tests.len().min((left / 3).max(1));
    if !whole {
        let words = words(cx, row, width);
        let all = words.len();
        let what = ("more line", "more lines");
        let words = some(t, words, (all, what), (width, left.saturating_sub(kept)));
        lines.extend(named(t, "Says", words));
    }
    let left = rows.saturating_sub(lines.len() + foot.len());
    let tests = some(t, tests, (all, ("more test", "more tests")), (width, left));
    lines.extend(named(t, "Tests", tests));
    lines.extend(foot);
    Detail::new(cx, title, right, lines)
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

/// How it stands now in words, which a list beside the detail shows only as a sign.
fn now(cx: &Cx<'_>, row: &Row) -> Vec<Line<'static>> {
    if !cx.narrow() {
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
    log.into_iter().chain(command).collect()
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

/// The file and line, and the targets that met it there.
fn place(row: &Row) -> String {
    let targets = say::list(&row.cause.targets());
    match &row.cause.newest().location {
        Some(place) => format!("{place} · {targets}"),
        None => targets,
    }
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

/// The cause as it was printed.
fn words(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let one = |text: &String| match fmt::cells(text) <= usize::from(width) {
        true => vec![Line::raw(text.clone())],
        false => wrapped(cx.theme, Role::Text, text, width),
    };
    row.cause.newest().cause.iter().flat_map(one).collect()
}

/// One test in each line, and how many there are. The document names the first few.
fn tests(t: &Theme, row: &Row) -> (Vec<Line<'static>>, usize) {
    let names = row.cause.parts.iter().flat_map(|p| &p.cases);
    let names: Vec<_> = names.map(|name| Line::raw(name.clone())).collect();
    let all = row.cause.tests() as usize;
    if names.is_empty() && all > 0 {
        let text = format!("{}, without names", fmt::count(all as u64, "test", "tests"));
        return (vec![Line::from(t.span(Role::Dim, text))], 1);
    }
    let all = all.max(names.len());
    (names, all)
}
