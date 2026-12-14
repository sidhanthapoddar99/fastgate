//! The selected target: its usual time of each day with its split, and its slowest tests.

mod days;
mod tests_of;

use super::rows::Row;
use crate::cx::Cx;
use crate::fmt;
use crate::model::sum::Ratio;
use crate::model::totals::target_threads;
use crate::pages::{Detail, Room};
use crate::say::fitting;
use crate::widgets::{self, halves};
use ratatui::text::Line;

/// The second half starts here when the days and the tests stand beside each other.
const HALF: u16 = 59;
/// From this many columns on they do.
const BESIDE: u16 = 100;
/// The head, seven days and the command.
const DAYS: usize = 9;
const NAME: u16 = 10;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let title = format!("{} · {}", row.project, row.speed.target);
    let (width, rows) = (room.width, usize::from(room.rows));
    let right = facts(
        cx,
        row,
        usize::from(width).saturating_sub(fmt::cells(&title) + 2),
    );
    let beside = width >= BESIDE;
    let foot = command(row).map(|c| command_lines(cx, c, width, !beside));
    let foot = foot.unwrap_or_default();
    let left_out = left_out(cx, row, (width, rows), foot.len());
    let days = match rows {
        DAYS.. => days::block(cx, row, if beside { HALF - 4 } else { width.min(76) }),
        _ => Vec::new(),
    };
    if foot.is_empty() {
        let mut lines = joined(left_out, days);
        lines.truncate(rows);
        return Detail::new(cx, title, right, lines);
    }
    let mut lines = match (days.is_empty(), beside && left_out.is_empty()) {
        (false, true) => halves(days, tests_of::block(cx, row, width - HALF, 8), HALF),
        _ => above(cx, row, joined(left_out, days), (width, rows), foot.len()),
    };
    lines.truncate(rows.saturating_sub(foot.len()));
    if lines.len() + foot.len() < rows {
        lines.push(Line::default());
    }
    lines.extend(foot);
    // A command that wraps over more rows than the box has keeps its first lines.
    lines.truncate(rows);
    Detail::new(cx, title, right, lines)
}

/// What a short row leaves out, first in the detail. Where the detail is small, its slowest
/// test comes before them, because the row has a sign for the change already.
fn left_out(
    cx: &Cx<'_>,
    row: &Row,
    (width, rows): (u16, usize),
    foot: usize,
) -> Vec<Line<'static>> {
    if !super::table::short(cx) {
        return Vec::new();
    }
    let mut lines = super::table::told_beside(cx, row, (width, NAME));
    if foot > 0 && tests_of::any(row) {
        // The head of the tests and one test.
        lines.truncate(rows.saturating_sub(foot + 2));
    }
    lines
}

/// The facts, a blank line and the days.
fn joined(facts: Vec<Line<'static>>, days: Vec<Line<'static>>) -> Vec<Line<'static>> {
    match (facts.is_empty(), days.is_empty()) {
        (false, false) => facts
            .into_iter()
            .chain([Line::default()])
            .chain(days)
            .collect(),
        (true, _) => days,
        (false, true) => facts,
    }
}

/// The days above the tests, where they cannot stand beside each other.
fn above(
    cx: &Cx<'_>,
    row: &Row,
    mut lines: Vec<Line<'static>>,
    (width, rows): (u16, usize),
    command: usize,
) -> Vec<Line<'static>> {
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    // The command and, where the days have room, a blank row before it.
    let foot = command + usize::from(rows >= DAYS);
    let left = rows.saturating_sub(lines.len() + foot);
    // A head without a test under it says nothing.
    if left > 1 {
        lines.extend(tests_of::block(cx, row, width, left));
    }
    lines
}

/// How many threads it kept busy and when it ran last, in as many words as fit.
fn facts(cx: &Cx<'_>, row: &Row, room: usize) -> String {
    let last = row.last.as_ref();
    let when = last.map(|l| format!("last ran {}", l.when));
    let when = when.unwrap_or_else(|| "it did not run itself".into());
    let place = last.map(|l| format!(" in {}", cx.facts.names.worktree(&l.worktree)));
    let place = place.unwrap_or_default();
    let threads = threads(cx, row).map(|n| format!("keeps {n} threads busy, {when}{place}"));
    let texts = threads.into_iter().chain([format!("{when}{place}"), when]);
    fitting(&texts.collect::<Vec<_>>(), room)
}

/// `14.2 of 32`, `at least 14.2 of 32`.
fn threads(cx: &Cx<'_>, row: &Row) -> Option<String> {
    let busy = target_threads(&row.speed.totals);
    if !row.is_test() || row.speed.totals.runs == 0 || busy == Ratio::Unknown {
        return None;
    }
    let all = cx.machine().ok().map(|m| format!(" of {}", m.threads));
    Some(busy.show(fmt::threads) + &all.unwrap_or_default())
}

/// The command on the line of its name, or, where it would be cut, wrapped under it with the
/// key that copies it on a line of its own.
fn command_lines(cx: &Cx<'_>, command: String, width: u16, short: bool) -> Vec<Line<'static>> {
    widgets::commands(cx.theme, ("See all", NAME), command, width, short)
}

pub(super) fn command(row: &Row) -> Option<String> {
    row.is_test()
        .then(|| crate::copy::slowest(&row.speed.target))
}
