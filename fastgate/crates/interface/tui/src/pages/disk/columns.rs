//! The columns of the table: which days each of the three ranges holds, and their heads.

use super::life;
use super::rows::{RANGES, place};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::totals::{Range, Window, covered, days};
use crate::pages::{Column, Sort};

/// The columns of the ranges, in the order of [`RANGES`].
pub(super) const NAMES: [&str; 3] = ["Today", "7 days", "30 days"];

pub(super) const WHO: &str = "Who wrote";
pub(super) const TREES: &str = "Worktrees";
pub(super) const FOLDERS: &str = "Folders";
pub(super) const RAN: &str = "Ran";
pub(super) const EACH: &str = "Each";
pub(super) const REUSED: &str = "Reused";

/// What a list of projects is sorted by, and the rows of one.
pub(super) const PROJECTS: &[Sort] = &[
    Sort::up(WHO),
    Sort::down(NAMES[0]),
    Sort::down(NAMES[1]),
    Sort::down(TREES),
    Sort::down(FOLDERS),
];
pub(super) const OPENED: &[Sort] = &[
    Sort::up(WHO),
    Sort::down(NAMES[0]),
    Sort::down(NAMES[1]),
    Sort::down(NAMES[2]),
    Sort::down(RAN),
    Sort::down(FOLDERS),
];

/// The days of a range in which fastgate counted.
fn held(cx: &Cx<'_>, range: Range) -> u32 {
    let w = range.window();
    let c = cx.commands().ok().filter(|c| c.oldest_ms.is_some());
    c.map_or(w.to + 1, |c| covered(c, &cx.facts.time, w))
}

/// The ranges with a column: 7 days and today of every project, and more inside one. In the first
/// days a longer range holds no more than a shorter one, so a second column would say the same.
pub(super) fn ranges(cx: &Cx<'_>) -> Vec<Range> {
    let mut all = RANGES.to_vec();
    if cx.lists_projects() {
        all.retain(|range| *range != Range::Month);
    }
    all.dedup_by_key(|range| held(cx, *range));
    all
}

/// A range's column: its name, or the days there are when fastgate began to count inside it.
pub(super) fn head(cx: &Cx<'_>, range: Range) -> String {
    let w = range.window();
    let held = held(cx, range);
    match range {
        Range::Today => "Today".into(),
        _ if held > w.to => NAMES[place(range)].into(),
        _ => fmt::count(held.into(), "day", "days"),
    }
}

/// The fewest cells of a name: `everything else` whole, after the place of a dot.
const NAME: u16 = 17;

/// Whether only the range in view has a column, and the detail says the others: beside the
/// detail, or where a column for every range would cut the names.
fn few(cx: &Cx<'_>) -> bool {
    let every = of(cx, &ranges(cx), true);
    let widths = crate::shell::layout::widths(&every, cx.list);
    cx.narrow() || widths.first().is_some_and(|name| *name < NAME)
}

/// The ranges with a column in the table.
pub(super) fn shown(cx: &Cx<'_>) -> Vec<Range> {
    let all = ranges(cx);
    if !few(cx) {
        return all;
    }
    let picked = place(cx.range());
    let near = all.iter().rposition(|r| place(*r) <= picked).unwrap_or(0);
    vec![all[near]]
}

/// The head of a range's column. Today's bytes of the disk go back to the last run before today.
/// When whole days without a run lie between, the head says so, and is true of every row.
fn named(cx: &Cx<'_>, range: Range) -> String {
    let older = || {
        let (w, time) = (range.window(), &cx.facts.time);
        let disk = life::home(cx.disks().ok()?).ok()?;
        let took = life::took(disk, time, w).filter(|took| took.older(w))?;
        let between = Window {
            from: 1,
            to: took.age.saturating_sub(1),
        };
        let quiet = days(cx.commands().ok()?, None, between).all(|d| d.runs == 0);
        quiet.then(|| format!("since {}", time.short(took.since_ms)))
    };
    let older = (range == Range::Today).then(older).flatten();
    older.unwrap_or_else(|| head(cx, range))
}

/// Every column of a table. `folders`: its rows hold build folders. A number has at most nine
/// cells: `~9,999 GB`.
pub(super) fn all(cx: &Cx<'_>, folders: bool) -> Vec<Column> {
    of(cx, &shown(cx), folders)
}

/// The columns with one for each of these ranges.
fn of(cx: &Cx<'_>, ranges: &[Range], folders: bool) -> Vec<Column> {
    let mut columns = vec![Column::rest(WHO)];
    for &range in ranges {
        let head = named(cx, range);
        let width = fmt::cells(&head).max(9) as u16;
        columns.push(Column::right(NAMES[place(range)], width).headed(head));
    }
    let projects = cx.lists_projects();
    if cx.width != Width::Compact {
        let of = head(cx, cx.range()).to_lowercase();
        let width = if cx.width == Width::Wide { 36 } else { 22 };
        columns.push(Column::left("Share", width).headed(format!("Share of {of}")));
    }
    if projects {
        columns.push(Column::right(TREES, 9));
    } else if !cx.narrow() {
        columns.push(Column::right(RAN, 6));
        columns.push(Column::right(EACH, 8));
    }
    // In a project the two boxes stand over each other, so both have a last column.
    let last = if folders { FOLDERS } else { REUSED };
    columns.push(Column::right(last, 9));
    columns
}
