//! The selected target: its usual time of each day with its split, and its slowest tests.

mod days;
mod tests_of;

use super::rows::Row;
use crate::cx::Cx;
use crate::fmt;
use crate::model::sum::Ratio;
use crate::model::totals::target_threads;
use crate::pages::{Copied, Detail, Room};
use crate::theme::Role;
use crate::widgets::{self, halves, label, told};
use ratatui::text::{Line, Span};
use std::path::PathBuf;

/// The second half starts here when the days and the tests stand beside each other.
const HALF: u16 = 59;
/// From this many columns on they do.
const BESIDE: u16 = 100;
/// The head, seven days and the command.
const DAYS: usize = 9;
const NAME: u16 = 10;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let right = super::table::against(cx, row, room.width / 2);
    let mut lines = facts(cx, row, room.width);
    let rows = usize::from(room.rows);
    let rest = rest(
        cx,
        row,
        Room {
            rows: u16::try_from(rows.saturating_sub(lines.len() + 1)).unwrap_or(0),
            ..room
        },
    );
    if !rest.is_empty() {
        lines.push(Line::default());
        lines.extend(rest);
    }
    lines.truncate(rows);
    Detail::details(right, lines)
}

/// What the row is and when it ran last, first in the box: its project, its target, its usual
/// time, its last run and how many threads it keeps busy.
fn facts(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let s = &row.speed;
    let project = widgets::dotted(Some(t.project(&s.project)), row.project.clone());
    let usual = s.usual.map_or_else(
        || Line::from(t.span(Role::Dim, "none yet, it needs 3 runs")),
        |ms| Line::from(Span::styled(fmt::took(ms), t.bold())),
    );
    let mut lines = vec![
        label(t, "Project", NAME, project.spans),
        label(
            t,
            "Target",
            NAME,
            vec![Span::styled(s.target.clone(), t.bold())],
        ),
        label(t, "Usual", NAME, usual.spans),
    ];
    let last = row.last.as_ref().map(|l| {
        let place = cx.facts.names.worktree(&l.worktree);
        format!("{} in {place}", l.when)
    });
    let last = last.unwrap_or_else(|| "it did not run itself".into());
    lines.extend(told(t, "Last ran", &last, width, NAME));
    if let Some(busy) = threads(cx, row) {
        lines.extend(told(
            t,
            "Threads",
            &format!("keeps {busy} busy"),
            width,
            NAME,
        ));
    }
    lines
}

/// Under the facts: what a short row leaves out, the days and the slowest tests, and the command
/// that lists every test's time.
fn rest(cx: &Cx<'_>, row: &Row, room: Room) -> Vec<Line<'static>> {
    let (width, rows) = (room.width, usize::from(room.rows));
    let beside = width >= BESIDE;
    let foot = match row.is_test() {
        true => copied(row).block_in(cx, "See all", room),
        false => Vec::new(),
    };
    let left_out = left_out(cx, row, (width, rows), foot.len());
    let days = match rows {
        DAYS.. => days::block(cx, row, if beside { HALF - 4 } else { width.min(76) }),
        _ => Vec::new(),
    };
    if foot.is_empty() {
        let mut lines = joined(left_out, days);
        lines.truncate(rows);
        return lines;
    }
    let mut lines = match (days.is_empty(), beside && left_out.is_empty()) {
        (false, true) => halves(days, tests_of::block(cx, row, width - HALF, 8), HALF),
        _ => above(cx, row, joined(left_out, days), (width, rows), foot.len()),
    };
    lines.truncate(rows.saturating_sub(foot.len()));
    if !lines.is_empty() && lines.len() + foot.len() < rows {
        lines.push(Line::default());
    }
    // A command that wraps over more rows than the box has keeps its heading and first lines.
    if lines.len() + foot.len() > rows {
        return lines;
    }
    lines.extend(foot);
    lines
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

/// `14.2 of 32`, `at least 14.2 of 32`.
fn threads(cx: &Cx<'_>, row: &Row) -> Option<String> {
    let busy = target_threads(&row.speed.totals);
    if !row.is_test() || row.speed.totals.runs == 0 || busy == Ratio::Unknown {
        return None;
    }
    let all = cx.machine().ok().map(|m| format!(" of {}", m.threads));
    Some(busy.show(fmt::threads) + &all.unwrap_or_default())
}

/// The command that lists every test's time, in the worktree that ran it last, because the
/// command looks up the project of its folder. `c` copies the same.
pub(super) fn copied(row: &Row) -> Copied {
    let Some(text) = command(row) else {
        return Copied::Nothing("A check has no tests to list.".into());
    };
    let last = row.last.as_ref();
    Copied::Text {
        text,
        folder: last.map(|l| PathBuf::from(&l.worktree)),
        note: last
            .is_none()
            .then(|| format!("Run it in a worktree of {}.", row.project)),
    }
}

fn command(row: &Row) -> Option<String> {
    row.is_test()
        .then(|| crate::copy::slowest(&row.speed.target))
}
