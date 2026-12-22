//! The columns of the table: which days each of the three ranges holds, and their heads.

use super::life;
use super::rows::{RANGES, place};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::totals::{Range, Window, covered, days};
use crate::pages::{Column, Sort};

/// The columns of the ranges, in the order of [`RANGES`].
pub(super) const NAMES: [&str; 3] = ["Today", "7 days", "30 days"];

pub(super) const SORTS: &[Sort] = &[
    Sort::up("Who wrote"),
    Sort::down(NAMES[0]),
    Sort::down(NAMES[1]),
    Sort::down(NAMES[2]),
    Sort::down("A run"),
    Sort::down("Folders"),
];

/// The days of a range in which fastgate counted.
fn held(cx: &Cx<'_>, range: Range) -> u32 {
    let w = range.window();
    let c = cx.commands().ok().filter(|c| c.oldest_ms.is_some());
    c.map_or(w.to + 1, |c| covered(c, &cx.facts.time, w))
}

/// The ranges with a column. In the first days a longer range holds no more than a shorter one,
/// so a second column would say the same.
pub(super) fn ranges(cx: &Cx<'_>) -> Vec<Range> {
    let mut all = RANGES.to_vec();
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
    let every = of(cx, &ranges(cx));
    let widths = crate::shell::layout::widths(&every, cx.list);
    cx.narrow() || widths.first().is_some_and(|name| *name < NAME)
}

/// The ranges with a column in the table.
pub(super) fn shown(cx: &Cx<'_>) -> Vec<Range> {
    let all = ranges(cx);
    if !few(cx) {
        return all;
    }
    let picked = place(cx.scope.range);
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

/// Every column of the table. A number has at most nine cells: `~9,999 GB`.
pub(super) fn all(cx: &Cx<'_>) -> Vec<Column> {
    of(cx, &shown(cx))
}

/// The columns with one for each of these ranges.
fn of(cx: &Cx<'_>, ranges: &[Range]) -> Vec<Column> {
    let mut columns = vec![Column::rest("Who wrote")];
    for &range in ranges {
        let head = named(cx, range);
        let width = fmt::cells(&head).max(9) as u16;
        columns.push(Column::right(NAMES[place(range)], width).headed(head));
    }
    if cx.width != Width::Compact {
        let of = head(cx, cx.scope.range).to_lowercase();
        let width = if cx.width == Width::Wide { 36 } else { 22 };
        columns.push(Column::left("Share", width).headed(format!("Share of {of}")));
        columns.push(Column::right("Runs", 5));
    }
    columns.push(Column::right("A run", 8));
    columns.push(Column::right("Folders", 8));
    columns
}
