//! The columns of both boxes, which stand under each other, and the cells of a row: a run that
//! goes on, one that waits and one that ended say the same things in the same places. Runs draws
//! what runs and waits with these cells too, under its own columns.

use super::WAITS;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{outcome, run_name};
use crate::pages::now::{Row, how_far, what_broke, why_waits};
use crate::pages::{Column, Drawn};
use crate::say::{self, starter};
use crate::shell::layout::needs;
use crate::theme::Role;
use fastgate_base::starter::Starter;
use ratatui::text::Line;

/// The cells of the three names, each as wide as its longest text.
pub(super) struct Names {
    project: u16,
    ran: u16,
    tree: u16,
}

const STARTED: &str = "Started";
const RESULT: &str = "Result";
const SIGN: &str = "";
const PROJECT: &str = "Project";
const RAN: &str = "What ran";
const TREE: &str = "Worktree";
const BY: &str = "By";
const TIME: &str = "Time";
/// The time on Runs, with a cell after it for the mark of a slow run, and the same with a cell
/// between the two.
pub(in crate::pages) const TIME_AND_MARK: &str = "Time ";
pub(in crate::pages) const WHOLE: &str = "Whole time";
/// How far it is, why it waits or what broke.
const MORE: &str = "More";

/// The fewest cells in which the last column says something.
const LEAST_MORE: u16 = 14;

/// The last column: how a live row stands, or what broke in a run that ended.
pub(in crate::pages) fn last(live: bool) -> Column {
    let head = if live { "How it stands" } else { "What broke" };
    Column::rest(MORE).headed(head)
}

impl Names {
    pub(super) fn of<'a>(cx: &Cx<'_>, rows: impl Iterator<Item = Row<'a>>) -> Self {
        let mut longest = [7, 8, 8];
        for said in rows.filter_map(|row| Said::of(cx, row)) {
            let texts = [&cx.facts.names.project(said.project), &said.ran, &said.tree];
            for (longest, text) in longest.iter_mut().zip(texts) {
                *longest = fmt::cells(text).max(*longest);
            }
        }
        let [project, ran, tree] = longest.map(|n| u16::try_from(n).unwrap_or(u16::MAX));
        Self {
            // The name stands after its dot.
            project: project.saturating_add(2),
            ran,
            tree,
        }
    }

    /// As many columns as fit, each name whole where the window has room for it.
    pub(super) fn columns(&self, cx: &Cx<'_>, live: bool) -> Vec<Column> {
        let most = |cells: u16, most: u16| cells.min(most);
        let whole = |project: u16, ran: u16, tree: u16| {
            vec![
                Column::left(STARTED, 9),
                Column::left(RESULT, 10),
                Column::left(PROJECT, project),
                Column::left(RAN, ran),
                Column::left(TREE, tree),
                Column::left(BY, starter::CELLS),
                Column::right(TIME, 7),
                last(live),
            ]
        };
        let sets = [
            whole(self.project, self.ran, self.tree),
            whole(
                most(self.project, 22),
                most(self.ran, 24),
                most(self.tree, 16),
            ),
            whole(
                most(self.project, 14),
                most(self.ran, 14),
                most(self.tree, 10),
            ),
        ];
        let fits = |set: &Vec<Column>| needs(set) + LEAST_MORE <= cx.list;
        sets.into_iter().find(fits).unwrap_or_else(|| self.few(cx))
    }

    /// Without what broke and, in a small window, who started it, which the detail says.
    fn few(&self, cx: &Cx<'_>) -> Vec<Column> {
        let (wide, by) = (cx.list >= 70, cx.list >= 84);
        let mut columns = vec![Column::left(STARTED, if wide { 9 } else { 7 })];
        columns.push(match wide {
            true => Column::left(RESULT, 10),
            false => Column::left(SIGN, 1),
        });
        columns.extend([
            Column::left(PROJECT, self.project.min(if wide { 16 } else { 14 })),
            Column::rest(RAN),
            Column::left(TREE, self.tree.min(if wide { 12 } else { 8 })),
        ]);
        columns.extend(by.then(|| Column::left(BY, starter::CELLS)));
        columns.push(Column::right(TIME, 7));
        columns
    }
}

/// How long the run has run, waited or took, for the `Time` column and its sort.
pub(super) fn took_ms(row: Row<'_>) -> Option<u64> {
    match row {
        Row::Run(r) => Some(r.running_ms),
        Row::Wait(w) => Some(w.waited_ms),
        Row::Ended(r) => Some(r.whole_ms),
        Row::Unread(_) => None,
    }
}

/// What every row says, whatever became of the run.
struct Said<'a> {
    started_ms: i64,
    /// Its sign, its word and its colour.
    state: (&'static str, &'static str, Role),
    project: &'a str,
    ran: String,
    tree: String,
    by: &'a Starter,
    took_ms: u64,
}

impl<'a> Said<'a> {
    fn of(cx: &Cx<'_>, row: Row<'a>) -> Option<Self> {
        let read_ms = cx.queue().map_or(0, |q| q.clock.read_at_ms);
        let since = |ms: u64| i64::try_from(read_ms.saturating_sub(ms)).unwrap_or(0);
        let tree = |path: &std::path::Path| cx.facts.names.worktree(&path.to_string_lossy());
        Some(match row {
            Row::Run(r) => Self {
                started_ms: since(r.running_ms),
                state: match r.holder_alive {
                    true => ("▸", "running", Role::Info),
                    false => ("!", "stuck", Role::Warn),
                },
                project: &r.project,
                ran: r.target.clone(),
                tree: tree(&r.worktree),
                by: &r.started_by,
                took_ms: r.running_ms,
            },
            Row::Wait(w) => Self {
                started_ms: since(w.waited_ms),
                state: ("○", "waiting", WAITS),
                project: &w.project,
                ran: w.target.clone(),
                tree: tree(&w.worktree),
                by: &w.started_by,
                took_ms: w.waited_ms,
            },
            Row::Ended(r) => Self {
                started_ms: r.started_ms,
                state: outcome(&r.result),
                project: &r.project,
                ran: run_name(r),
                tree: cx.facts.names.worktree(&r.worktree),
                by: &r.started_by,
                took_ms: r.whole_ms,
            },
            Row::Unread(_) => return None,
        })
    }
}

/// When the run began, as far as the queue says it, and how long it has run or waited.
pub(in crate::pages) fn times(cx: &Cx<'_>, row: Row<'_>) -> Option<(i64, u64)> {
    Said::of(cx, row).map(|said| (said.started_ms, said.took_ms))
}

pub(in crate::pages) fn cells(cx: &Cx<'_>, row: Row<'_>, drawn: Drawn<'_>) -> Vec<Line<'static>> {
    let (t, time) = (cx.theme, &cx.facts.time);
    let Some(said) = Said::of(cx, row) else {
        let Row::Unread(why) = row else {
            return Vec::new();
        };
        // The row has no columns of its own, so its reason stands in the widest one.
        return drawn.row(|name, _| match name {
            STARTED => Line::raw("unknown"),
            RAN if !drawn.has(MORE) => Line::raw(why.to_owned()),
            MORE => Line::raw(why.to_owned()),
            _ => Line::default(),
        });
    };
    let (sign, word, role) = said.state;
    let took = |after: &str| Line::raw(format!("{}{after}", fmt::took(said.took_ms)));
    drawn.row(|name, cells| match name {
        STARTED if cells < 9 => Line::raw(time.short(said.started_ms)),
        STARTED => Line::raw(time.when(said.started_ms)),
        SIGN => Line::from(t.span(role, sign)),
        RESULT => Line::from(t.span(role, format!("{sign} {word}"))),
        PROJECT => say::project(cx, said.project),
        RAN => Line::raw(said.ran.clone()),
        TREE => Line::raw(said.tree.clone()),
        BY => starter::cell(t, said.by),
        TIME => took(""),
        // The digits stand over those of the runs that ended, which have a mark after them.
        TIME_AND_MARK => took(" "),
        WHOLE => took("  "),
        _ => Line::from(t.span(Role::Dim, more(cx, row, usize::from(cells)))),
    })
}

fn more(cx: &Cx<'_>, row: Row<'_>, room: usize) -> String {
    match row {
        Row::Run(r) => how_far(cx, r, room),
        Row::Wait(w) => why_waits(cx, w, room),
        Row::Ended(r) => what_broke(r).unwrap_or_default(),
        Row::Unread(_) => String::new(),
    }
}
