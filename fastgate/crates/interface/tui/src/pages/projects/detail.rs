//! What the box under a list of projects says of one, on every page the same: its folder, what
//! runs in it now, what fails, and how the last run of each of its worktrees went.

use super::Who;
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
/// More of its newest runs than any window has rows for.
const MOST: usize = 60;

/// `first`: what the page itself says of it.
pub(super) fn detail(cx: &Cx<'_>, who: &Who, first: Option<Part>, room: Room) -> Detail {
    let t = cx.theme;
    let names = &cx.facts.names;
    let mut lines = Vec::new();
    let mut parts: Vec<Part> = first.into_iter().collect();
    let mut spare = Vec::new();
    if let Who::Project(id) = who {
        let folder = super::folder(cx, id).map(|folder| names.path(&folder.to_string_lossy()));
        let folder = folder.unwrap_or_else(|| fmt::UNKNOWN.to_owned());
        lines.push(label(t, "Folder", NAME, vec![Span::raw(folder)]));
        lines.extend(live(cx, id));
        parts.extend([failing(cx, id, room), worktrees(cx, id, room)]);
        spare = newest(cx, id, room);
    }
    let last = parts.len().saturating_sub(1);
    for (at, (name, part)) in parts.into_iter().enumerate() {
        if room.scrolls() {
            lines.push(Line::default());
            lines.push(heading(t, name, room.width));
            lines.extend(part);
        } else {
            // In a few rows each part gives its first line, and the last one takes the rest.
            let most = if at < last { 1 } else { usize::MAX };
            let part = part.into_iter().take(most).enumerate();
            lines.extend(part.map(|(n, line)| {
                let name = if n == 0 { name } else { "" };
                label(t, name, NAME, line.spans)
            }));
        }
    }
    Detail {
        spare,
        ..Detail::named(cx, &who.name(cx), "", lines, room)
    }
}

/// Its newest runs under their heading, for the rows that the rest leaves.
fn newest(cx: &Cx<'_>, id: &str, room: Room) -> Vec<Line<'static>> {
    let Ok(commands) = cx.commands() else {
        return Vec::new();
    };
    let runs = commands.runs.iter().filter(|run| run.project == id);
    let runs: Vec<&CommandRun> = runs.take(MOST).collect();
    let lines = table(cx, &runs, [When, Result, Ran, Tree, Took, By], room.width);
    let head = heading(cx.theme, "Newest runs", room.width);
    std::iter::once(head).chain(lines).collect()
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

/// A heading, and what stands under it.
pub(super) type Part = (&'static str, Vec<Line<'static>>);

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
    let width = match room.scrolls() {
        true => room.width,
        false => room.width.saturating_sub(NAME),
    };
    let columns = [Tree, Result, When, Ran, Took, By];
    (name, table(cx, &runs, columns, width))
}

/// What a line says of a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Says {
    Tree,
    Result,
    When,
    Ran,
    Took,
    By,
}
use Says::{By, Ran, Result, Took, Tree, When};

/// The runs, each on a line, in columns two cells apart. Who started them goes first where there
/// is no room for all.
fn table(cx: &Cx<'_>, runs: &[&CommandRun], columns: [Says; 6], room: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let tree = |run: &CommandRun| cx.facts.names.worktree(&run.worktree);
    let longest = |text: &dyn Fn(&CommandRun) -> String, most: u16| {
        let cells = runs.iter().map(|run| fmt::cells(&text(run))).max();
        u16::try_from(cells.unwrap_or(0)).unwrap_or(most).min(most)
    };
    let trees = longest(&tree, room / 3);
    let ran = longest(&|run| run_name(run), room / 4);
    let width = |says| match says {
        Tree => trees,
        Ran => ran,
        Result | When => 9,
        Took => 7,
        By => starter::CELLS,
    };
    let cell = |run: &CommandRun, says| match says {
        Tree => Line::raw(tree(run)),
        Ran => Line::raw(run_name(run)),
        Result => {
            let (sign, word, role) = outcome(&run.result);
            Line::from(t.span(role, format!("{sign} {word}")))
        }
        When => Line::raw(cx.facts.time.when(run_ended(run))),
        Took => Line::raw(fmt::took(run.whole_ms)),
        By => starter::cell(t, &run.started_by),
    };
    let whole = columns.iter().map(|says| width(*says)).sum::<u16>() + 5 * 2;
    let shown = |says: &&Says| **says != By || whole <= room;
    let line = |run: &&CommandRun| {
        let mut line = Line::default();
        for says in columns.iter().filter(shown) {
            if !line.spans.is_empty() {
                line.push_span(Span::raw("  "));
            }
            let side = if *says == Took {
                Side::Right
            } else {
                Side::Left
            };
            line.extend(filled(cell(run, *says), width(*says), side).spans);
        }
        line
    };
    runs.iter().map(line).collect()
}
