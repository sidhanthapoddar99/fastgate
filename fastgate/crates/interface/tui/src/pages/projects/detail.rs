//! What the box under a list of projects says of one, on every page the same: its folder, what
//! runs in it now, what fails, and how the last run of each of its worktrees went.

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::causes::{cause_rows, state};
use crate::model::runs::{outcome, run_ended, run_name};
use crate::pages::Side;
use crate::pages::{Detail, Room};
use crate::say::{self, starter};
use crate::theme::Role;
use crate::widgets::details::heading;
use crate::widgets::{dash, filled, label};
use fastgate_status::{CauseState, CommandRun};
use ratatui::text::{Line, Span};

/// The cells of the names beside the facts.
const NAME: u16 = 12;

pub(super) fn detail(cx: &Cx<'_>, id: &str, room: Room) -> Detail {
    let t = cx.theme;
    let names = &cx.facts.names;
    let folder = names.folder(id).map(|folder| names.path(folder));
    let folder = folder.unwrap_or_else(|| fmt::UNKNOWN.to_owned());
    let mut lines = vec![label(t, "Folder", NAME, vec![Span::raw(folder)])];
    lines.extend(live(cx, id));
    let parts = [failing(cx, id, room), worktrees(cx, id, room)];
    for (at, (name, part)) in parts.into_iter().enumerate() {
        if room.scrolls() {
            lines.push(Line::default());
            lines.push(heading(t, name, room.width));
            lines.extend(part);
        } else {
            // In a few rows each part gives its first line, and the worktrees take the rest.
            let most = if at == 0 { 1 } else { usize::MAX };
            let part = part.into_iter().take(most).enumerate();
            lines.extend(part.map(|(n, line)| {
                let name = if n == 0 { name } else { "" };
                label(t, name, NAME, line.spans)
            }));
        }
    }
    Detail::named(cx, &names.project(id), "", lines, room)
}

/// What runs and what waits in it, each on a line.
fn live(cx: &Cx<'_>, id: &str) -> Vec<Line<'static>> {
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let t = cx.theme;
    let within = |tree: &std::path::Path| cx.facts.names.within(&tree.to_string_lossy());
    let runs = q.running.iter().filter(|r| !r.claim && r.project == id);
    let runs = runs.map(|r| {
        let what = format!("{}{}", r.target, within(&r.worktree));
        ("Runs now", what, format!("for {}", fmt::took(r.running_ms)))
    });
    let waits = q.waiting.iter().filter(|w| w.project == id);
    let waits = waits.map(|w| {
        let what = format!("{}{}", w.target, within(&w.worktree));
        ("Waits", what, format!("for {}", fmt::took(w.waited_ms)))
    });
    let mut before = "";
    let line = |(name, what, time): (&'static str, String, String)| {
        let said = if name == before { "" } else { name };
        before = name;
        let time = t.span(Role::Dim, format!("  {time}"));
        label(t, said, NAME, vec![Span::raw(what), time])
    };
    runs.chain(waits).map(line).collect()
}

type Part = (&'static str, Vec<Line<'static>>);

/// What fails in it now, met last first.
fn failing(cx: &Cx<'_>, id: &str, room: Room) -> Part {
    let t = cx.theme;
    let name = "Fails now";
    let causes = match cx.commands() {
        Ok(c) => c.causes.iter(),
        Err(gap) => return (name, vec![Line::from(crate::widgets::gap(t, &gap))]),
    };
    let rows = cause_rows(causes.filter(|c| c.project == id && c.now == CauseState::Failing));
    if rows.is_empty() {
        return (name, vec![Line::from(t.span(Role::Dim, "nothing"))]);
    }
    let width = match room.scrolls() {
        true => room.width,
        false => room.width.saturating_sub(NAME),
    };
    let line = |row: &crate::model::causes::CauseRow| {
        let (sign, _, role) = state(CauseState::Failing);
        let cause = row.newest();
        let why = say::cause::line(&cause.cause);
        let why = why
            .or_else(|| cause.cases.first().cloned())
            .unwrap_or_default();
        let line = Line::from(vec![
            t.span(role, format!("{sign} ")),
            Span::raw(say::list(&row.targets())),
            t.span(Role::Dim, format!("  {why}")),
        ]);
        crate::widgets::cut(line, width)
    };
    (name, rows.iter().map(line).collect())
}

/// Its worktrees, the one that ran last first, with the last run of each in columns.
fn worktrees(cx: &Cx<'_>, id: &str, room: Room) -> Part {
    let t = cx.theme;
    let name = "Worktrees";
    let runs = match cx.last_runs() {
        Ok(runs) => runs,
        Err(Gap::Reading) => return (name, vec![Line::from(t.span(Role::Dim, "reading…"))]),
        Err(gap) => return (name, vec![Line::from(crate::widgets::gap(t, &gap))]),
    };
    let mut runs: Vec<&CommandRun> = runs.iter().filter(|run| run.project == id).collect();
    runs.sort_by_key(|run| std::cmp::Reverse(run_ended(run)));
    if runs.is_empty() {
        return (name, vec![Line::from(dash(t))]);
    }
    let tree = |run: &CommandRun| cx.facts.names.worktree(&run.worktree);
    let longest = |text: &dyn Fn(&CommandRun) -> String, most: u16| {
        let cells = runs.iter().map(|run| fmt::cells(&text(run))).max();
        u16::try_from(cells.unwrap_or(0)).unwrap_or(most).min(most)
    };
    let trees = longest(&tree, room.width / 3);
    let ran = longest(&|run| run_name(run), room.width / 4);
    let room = match room.scrolls() {
        true => room.width,
        false => room.width.saturating_sub(NAME),
    };
    // The columns before the last, and two cells between each.
    let by = trees + ran + 9 + 9 + 7 + 5 * 2 + starter::CELLS <= room;
    let line = |run: &&CommandRun| {
        let (sign, word, role) = outcome(&run.result);
        let when = cx.facts.time.when(run_ended(run));
        let cells = [
            (Line::raw(tree(run)), trees, Side::Left),
            (
                Line::from(t.span(role, format!("{sign} {word}"))),
                9,
                Side::Left,
            ),
            (Line::raw(when), 9, Side::Left),
            (Line::raw(run_name(run)), ran, Side::Left),
            (Line::raw(fmt::took(run.whole_ms)), 7, Side::Right),
            (
                starter::cell(t, &run.started_by),
                starter::CELLS,
                Side::Left,
            ),
        ];
        let mut line = Line::default();
        for (cell, width, side) in cells.into_iter().take(if by { 6 } else { 5 }) {
            if !line.spans.is_empty() {
                line.push_span(Span::raw("  "));
            }
            line.extend(filled(cell, width, side).spans);
        }
        line
    };
    (name, runs.iter().map(line).collect())
}
