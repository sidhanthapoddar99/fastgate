//! The columns of the table: what went to the SSD in each of three ranges, and for the range in
//! view how much was written in all, how much of it to RAM, and what caching saved.

use super::life;
use super::rows::{RANGES, Row, place};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::totals::{Range, Window, covered, days};
use crate::pages::{Column, Sort};
use fastgate_base::written::Shown;

/// The ranges by their words, in the order of [`RANGES`].
const NAMES: [&str; 3] = ["Today", "7 days", "30 days"];
/// Their columns: the bytes to the SSD.
pub(super) const SSD: [&str; 3] = ["SSD today", "SSD 7 days", "SSD 30 days"];

pub(super) const WHO: &str = "Who wrote";
pub(super) const WRITTEN: &str = "Written";
pub(super) const RAM: &str = "RAM";
pub(super) const REUSED: &str = "Reused";
pub(super) const CACHED: &str = "Cached";
pub(super) const TREES: &str = "Worktrees";
pub(super) const FOLDERS: &str = "Folders";
pub(super) const RAN: &str = "Ran";
pub(super) const EACH: &str = "Each";
pub(super) const REUSES: &str = "Reuses";

/// What a list of projects is sorted by, and the rows of one.
pub(super) const PROJECTS: &[Sort] = &[
    Sort::up(WHO),
    Sort::down(SSD[0]),
    Sort::down(SSD[1]),
    Sort::down(TREES),
    Sort::down(FOLDERS),
    Sort::down(WRITTEN),
    Sort::down(RAM),
    Sort::down(REUSED),
    Sort::down(CACHED),
];
pub(super) const OPENED: &[Sort] = &[
    Sort::up(WHO),
    Sort::down(SSD[0]),
    Sort::down(SSD[1]),
    Sort::down(SSD[2]),
    Sort::down(RAN),
    Sort::down(FOLDERS),
    Sort::down(WRITTEN),
    Sort::down(RAM),
    Sort::down(REUSED),
    Sort::down(CACHED),
];

/// The columns that a table has room for. What one leaves out, the detail says.
#[derive(Debug, Clone, Copy)]
struct Set {
    /// A column for every range, or only for the one in view.
    every: bool,
    share: bool,
    /// How many worktrees it has, or how often its checks ran and what one run wrote.
    counts: bool,
    /// Beside the SSD: how much was written in all and to RAM, and what caching saved.
    split: &'static [&'static str],
    last: bool,
}

/// From the most columns to the fewest.
const SETS: [Set; 7] = {
    let all = Set {
        every: true,
        share: true,
        counts: true,
        split: &[WRITTEN, RAM, REUSED, CACHED],
        last: true,
    };
    let bare = Set {
        every: false,
        share: false,
        counts: false,
        ..all
    };
    [
        all,
        Set {
            share: false,
            ..all
        },
        Set {
            every: true,
            ..bare
        },
        Set {
            counts: true,
            ..bare
        },
        bare,
        Set {
            split: &[WRITTEN, RAM, CACHED],
            last: false,
            ..bare
        },
        Set {
            split: &[CACHED],
            ..bare
        },
    ]
};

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

/// The fewest cells of a name: `everything else` whole, after the place of a dot. Beside a share,
/// which only repeats the numbers as a bar, a name has more.
const NAME: u16 = 17;
const BESIDE_SHARE: u16 = 24;

/// The most columns that leave the names their cells.
fn set(cx: &Cx<'_>) -> Set {
    let fits = |set: &&Set| {
        let widths = crate::shell::layout::widths(&of(cx, set, true), cx.list);
        let least = if set.share { BESIDE_SHARE } else { NAME };
        widths.first().is_some_and(|name| *name >= least)
    };
    *SETS.iter().find(fits).unwrap_or(&SETS[SETS.len() - 1])
}

/// The ranges with a column in the table.
pub(super) fn shown(cx: &Cx<'_>) -> Vec<Range> {
    columns_of(cx, set(cx).every)
}

fn columns_of(cx: &Cx<'_>, every: bool) -> Vec<Range> {
    let all = ranges(cx);
    if every {
        return all;
    }
    let picked = place(cx.range());
    let near = all.iter().rposition(|r| place(*r) <= picked).unwrap_or(0);
    vec![all[near]]
}

/// Since when today's column counts. Today's bytes of the disk go back to the last run before
/// today. When whole days without a run lie between, the head says so, and is true of every row.
fn older(cx: &Cx<'_>, range: Range) -> Option<String> {
    let (w, time) = (range.window(), &cx.facts.time);
    let disk = life::home(cx.disks().ok()?).ok()?;
    let took = life::took(disk, time, w).filter(|took| range == Range::Today && took.older(w))?;
    let between = Window {
        from: 1,
        to: took.age.saturating_sub(1),
    };
    let quiet = days(cx.commands().ok()?, None, between).all(|d| d.runs == 0);
    quiet.then(|| format!("SSD since {}", time.short(took.since_ms)))
}

/// Every column of a table. `folders`: its rows hold build folders.
pub(super) fn all(cx: &Cx<'_>, folders: bool) -> Vec<Column> {
    of(cx, &set(cx), folders)
}

/// A number of bytes has at most nine cells, `~9,999 GB`, and one more where it can be an estimate
/// that also lacks some checks.
fn of(cx: &Cx<'_>, set: &Set, folders: bool) -> Vec<Column> {
    let split = |name, width| {
        let there = set.split.contains(&name);
        there.then(|| Column::right(name, width))
    };
    let mut columns = vec![Column::rest(WHO)];
    columns.extend(split(WRITTEN, 9));
    let ranges = columns_of(cx, set.every);
    for &range in &ranges {
        let head = older(cx, range).unwrap_or_else(|| match ranges.len() {
            1 => "SSD".into(),
            _ => format!("SSD {}", head(cx, range)),
        });
        // One more than the head, for the sign of a sort.
        let width = (fmt::cells(&head) + 1).max(9) as u16;
        columns.push(Column::right(SSD[place(range)], width).headed(head));
    }
    let saved = [split(RAM, 9), split(REUSED, 10), split(CACHED, 7)];
    columns.extend(saved.into_iter().flatten());
    if set.share {
        let of = head(cx, cx.range()).to_lowercase();
        let width = if cx.width == Width::Wide { 36 } else { 22 };
        columns.push(Column::left("Share", width).headed(format!("Share of {of}")));
    }
    if set.counts && cx.lists_projects() {
        columns.push(Column::right(TREES, 9));
    } else if set.counts {
        columns.push(Column::right(RAN, 6));
        columns.push(Column::right(EACH, 8));
    }
    // In a project the two boxes stand over each other, so both have a last column.
    let last = if folders { FOLDERS } else { REUSES };
    columns.extend(set.last.then(|| Column::right(last, 9)));
    columns
}

/// The cell of a column on where a row's bytes went. `None`: the column is another one.
pub(super) fn split(row: &Row, name: &str) -> Option<String> {
    let text: fn(Shown) -> String = match name {
        WRITTEN => |shown| shown.written,
        RAM => |shown| shown.ram,
        REUSED => |shown| shown.reused,
        CACHED => |shown| shown.cached,
        _ => return None,
    };
    let shown = row.bytes.map(|bytes| bytes.shown(fmt::disk));
    Some(shown.map_or_else(|| "—".into(), text))
}
