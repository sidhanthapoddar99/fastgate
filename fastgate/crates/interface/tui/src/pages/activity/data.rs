//! What the page shows, worked out once from the store's sums: the slots of the graphs, the days
//! in view against the days before, each starter, and the week by hour.

use super::sums::{self, Slot, Sums};
use super::tiles::Numbers;
use super::timeline;
use crate::cx::Cx;
use crate::model::look::{Days, Measure};
use fastgate_status::{Activity, StarterSums};
use std::collections::BTreeMap;

/// The cells at the right of a graph that its scale takes, and its left edge.
pub(super) const GUTTER: u16 = 12;

/// One who started runs: an agent, `person`, `ci`, `script` or `unknown`.
#[derive(Debug, Clone)]
pub(super) struct Starter {
    pub(super) name: String,
    pub(super) sums: Sums,
    /// Its habits over the days in view, of every project. `None` when the store has none.
    pub(super) habits: Option<StarterSums>,
}

#[derive(Debug, Clone)]
pub(super) struct Data {
    pub(super) slots: Vec<Slot>,
    pub(super) now: Sums,
    /// The same number of days before, when the store keeps all of them.
    pub(super) before: Option<Sums>,
    /// Most runs first.
    pub(super) starters: Vec<Starter>,
    /// Days before today of the oldest kept command. `None` when there is none, or when the
    /// local time to count days by is unknown; `kept` tells the two apart.
    pub(super) oldest: Option<u32>,
    /// The store keeps at least one command.
    pub(super) kept: bool,
    pub(super) keep_days: u32,
    pub(super) left_out: u64,
    /// The last 7 days by weekday, from Monday, and by hour.
    pub(super) week: Vec<Vec<Sums>>,
    /// Each day in view, the newest first. `None`: before the store has numbers.
    pub(super) days: Vec<(u32, Option<Sums>)>,
    /// The processor's threads and the memory, from the machine part, to scale the graphs.
    pub(super) threads: Option<u32>,
    pub(super) memory: Option<u64>,
    /// The lines of bars the graph last drew. The graph is drawn before the detail, which tells
    /// the parts too small for them.
    pub(super) bar_rows: std::cell::Cell<u16>,
}

impl Data {
    pub(super) fn of(cx: &Cx<'_>, a: &Activity) -> Self {
        let look = cx.scope.look;
        let project = cx.scope.project();
        let time = &cx.facts.time;
        let oldest = a.oldest_ms.and_then(|ms| time.age(ms));
        let count = match look.days {
            Days::Kept => a.keep_days.max(Days::Month.count()),
            days => days.count(),
        };
        let cells = timeline::chart_cells(cx);
        let spans = sums::spans((look.days, count), cells, time.hour().unwrap_or(23));
        let slots = sums::slots(&spans, (&a.hours, &a.days), project, oldest);
        let (now, by_starter) = sums::range(&a.days, (0, count - 1), project);
        let before = (look.days != Days::Kept && oldest.is_some_and(|o| o >= 2 * count - 1))
            .then(|| sums::range(&a.days, (count, 2 * count - 1), project).0);
        let machine = cx.machine().ok();
        Self {
            slots,
            now,
            before,
            starters: starters(a, by_starter, count),
            oldest,
            kept: a.oldest_ms.is_some(),
            keep_days: a.keep_days,
            left_out: a.left_out,
            week: week(cx, a, project),
            days: days(a, count, project, oldest),
            threads: machine.map(|m| m.threads),
            memory: machine.map(|m| m.memory_total),
            bar_rows: std::cell::Cell::new(0),
        }
    }

    pub(super) fn numbers(&self, cx: &Cx<'_>) -> Numbers<'_> {
        Numbers {
            days: cx.scope.look.days,
            now: &self.now,
            before: self.before.as_ref(),
            oldest: self.oldest,
            kept: self.kept,
        }
    }

    /// The most a slot of the graph holds in the measure, for its scale. At least 1.
    pub(super) fn top(&self, measure: Measure) -> u64 {
        let values = self.slots.iter().filter_map(|s| s.all.value(measure));
        values.max().unwrap_or(0).max(1)
    }
}

fn starters(a: &Activity, by: BTreeMap<String, Sums>, count: u32) -> Vec<Starter> {
    let mut all: Vec<Starter> = by
        .into_iter()
        .map(|(name, sums)| Starter {
            habits: a
                .starters
                .iter()
                // The narrowed toggle left the one kind that counts the runs the buckets do.
                .find(|s| s.days == count && s.starter == name)
                .cloned(),
            name,
            sums,
        })
        .collect();
    all.sort_by(|a, b| b.sums.runs.cmp(&a.sums.runs).then(a.name.cmp(&b.name)));
    all
}

fn week(cx: &Cx<'_>, a: &Activity, project: Option<&str>) -> Vec<Vec<Sums>> {
    let mut grid = vec![vec![Sums::default(); 24]; 7];
    let shown = |b: &&fastgate_status::Bucket| project.is_none_or(|p| b.project == p);
    for b in a.hours.iter().filter(shown).filter(|b| b.age < 7) {
        let (Some(day), Some(hour)) = (cx.facts.time.weekday_place(b.age), b.hour) else {
            continue;
        };
        if let Some(cell) = grid.get_mut(day).and_then(|d| d.get_mut(usize::from(hour))) {
            cell.add(b);
        }
    }
    grid
}

fn days(
    a: &Activity,
    count: u32,
    project: Option<&str>,
    oldest: Option<u32>,
) -> Vec<(u32, Option<Sums>)> {
    (0..count)
        .map(|age| {
            let (sums, _) = sums::range(&a.days, (age, age), project);
            let held = sums.runs > 0 || oldest.is_some_and(|o| age <= o);
            (age, held.then_some(sums))
        })
        .collect()
}
