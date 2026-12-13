//! One row of the page with what its detail needs, worked out when a document comes: the times
//! of each day, when it ran last, and its slowest tests.

use crate::cx::{Cx, Gap};
use crate::model::speed::{Change, SpeedRow, speed_rows};
use crate::model::totals::{Range, Totals, all_counted};
use crate::pages::{Item, RowKey, Val};
use fastgate_status::{CaseTimes, CommandRun, Commands, TargetDay};
use std::collections::BTreeMap;

const HOUR: i64 = 3_600_000;

pub(super) struct Row {
    pub(super) speed: SpeedRow,
    /// The project's short name.
    pub(super) project: String,
    /// The last 7 days, or the last 4 weeks of a month. Oldest first.
    pub(super) bars: Vec<Bar>,
    pub(super) last: Option<Last>,
    /// Slowest first.
    pub(super) tests: Result<Vec<CaseTimes>, Gap>,
    /// Whether every day of the time before was counted.
    pub(super) before_counted: bool,
}

/// One day, or one week.
pub(super) struct Bar {
    /// `Thu`, `Today`, or the week's first day.
    pub(super) name: String,
    pub(super) usual: Option<u64>,
    pub(super) totals: Totals,
    /// It ended before fastgate began to count, so whether it ran is not known.
    pub(super) too_early: bool,
}

/// The newest run.
pub(super) struct Last {
    pub(super) when: String,
    pub(super) worktree: String,
}

impl Row {
    pub(super) fn is_test(&self) -> bool {
        self.speed.kind == "test"
    }
}

type Key<'a> = (&'a str, &'a str, &'a str);

fn key_of(d: &TargetDay) -> Key<'_> {
    (&d.project, &d.kind, &d.target)
}

/// The kept data by target, from one pass over each list, because there can be hundreds of
/// targets and thousands of runs.
struct ByTarget<'a> {
    days: BTreeMap<Key<'a>, Vec<&'a TargetDay>>,
    newest: BTreeMap<Key<'a>, &'a CommandRun>,
}

fn by_target<'a>(cx: &Cx<'a>, c: &'a Commands) -> ByTarget<'a> {
    let mut days: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for d in c.targets.iter().filter(|d| cx.shows(&d.project)) {
        days.entry(key_of(d)).or_default().push(d);
    }
    let mut newest = BTreeMap::new();
    for run in &c.runs {
        for t in &run.targets {
            let key = (run.project.as_str(), t.kind.as_str(), t.target.as_str());
            newest.entry(key).or_insert(run);
        }
    }
    ByTarget { days, newest }
}

/// The slowest tests of each row, slowest first. A check has none.
fn tests_of(cx: &Cx<'_>, rows: &[SpeedRow]) -> Vec<Result<Vec<CaseTimes>, Gap>> {
    let is_test = |row: &SpeedRow| row.kind == "test";
    let cases = match cx.cases() {
        Ok(cases) => &cases.slowest,
        Err(gap) => {
            let none = |row| {
                if is_test(row) {
                    Err(gap.clone())
                } else {
                    Ok(Vec::new())
                }
            };
            return rows.iter().map(none).collect();
        }
    };
    let mut by: BTreeMap<(&str, &str), Vec<CaseTimes>> = BTreeMap::new();
    for case in cases {
        let key = (case.project.as_str(), case.target.as_str());
        by.entry(key).or_default().push(case.clone());
    }
    // Each target has one row of this kind, so its tests can move there.
    let mut own = Vec::with_capacity(rows.len());
    for row in rows {
        let key = (row.project.as_str(), row.target.as_str());
        let mine = is_test(row).then(|| by.remove(&key)).flatten();
        own.push(Ok(mine.unwrap_or_default()));
    }
    own
}

pub(super) fn rows(cx: &Cx<'_>, c: &Commands) -> Vec<Row> {
    let kept = by_target(cx, c);
    let found = speed_rows(c, cx.scope.project.as_deref(), cx.scope.range);
    let tests = tests_of(cx, &found);
    let before_counted = all_counted(c, &cx.facts.time, cx.scope.range.before());
    let row = |(speed, tests): (SpeedRow, _)| {
        let key = (&*speed.project, &*speed.kind, &*speed.target);
        let days = kept.days.get(&key).map(Vec::as_slice).unwrap_or_default();
        Row {
            project: cx.facts.names.project(&speed.project),
            bars: bars(cx, days),
            last: last(cx, kept.newest.get(&key).copied(), days),
            tests,
            before_counted,
            speed,
        }
    };
    found.into_iter().zip(tests).map(row).collect()
}

fn bars(cx: &Cx<'_>, days: &[&TargetDay]) -> Vec<Bar> {
    let (count, each) = match cx.scope.range {
        Range::Month => (4, 7),
        Range::Today | Range::Week => (7, 1),
    };
    let counted = cx.commands().ok().and_then(|c| c.oldest_ms);
    let counted = counted.and_then(|ms| cx.facts.time.age(ms));
    let one = |back: u32| {
        let ages = back * each..(back + 1) * each;
        let mine = days.iter().filter(|d| ages.contains(&d.age));
        Bar {
            too_early: counted.is_some_and(|age| back * each > age),
            ..bar(cx, mine.copied(), (back + 1) * each - 1, each > 1)
        }
    };
    (0..count).rev().map(one).collect()
}

/// `age` is that of its oldest day.
fn bar<'a>(cx: &Cx<'_>, days: impl Iterator<Item = &'a TargetDay>, age: u32, week: bool) -> Bar {
    let (mut times, mut totals) = (Vec::new(), Totals::default());
    for d in days {
        times.extend(&d.full_ms);
        totals.add(d);
    }
    times.sort_unstable();
    Bar {
        name: match age {
            0 => "Today".into(),
            _ => day(cx, age, week),
        },
        usual: times.get(times.len().saturating_sub(1) / 2).copied(),
        totals,
        too_early: false,
    }
}

/// `Thu` in the last week, `29 Nov` before it or when a date is asked for. A day can have 23 or
/// 25 hours, so the time this many days ago can lie just outside that day.
fn day(cx: &Cx<'_>, age: u32, date: bool) -> String {
    let now = cx.facts.time.at_ms;
    let then = now.saturating_sub(i64::from(age) * 24 * HOUR);
    let near = [then, then - 2 * HOUR, then + 2 * HOUR];
    let inside = near.iter().find(|ms| cx.facts.time.age(**ms) == Some(age));
    match inside {
        Some(ms) => {
            let date = date.then(|| cx.facts.time.date(*ms)).flatten();
            date.unwrap_or_else(|| cx.facts.time.short(*ms))
        }
        None => format!("-{age}d"),
    }
}

/// From the listed runs, which know the time, else from the newest day that has one.
fn last(cx: &Cx<'_>, run: Option<&CommandRun>, days: &[&TargetDay]) -> Option<Last> {
    if let Some(run) = run {
        return Some(Last {
            when: cx.facts.time.when(run.started_ms),
            worktree: run.worktree.clone(),
        });
    }
    let ran = days.iter().filter(|d| d.runs > 0);
    let newest = ran.min_by_key(|d| d.age)?;
    Some(Last {
        when: match newest.age {
            0 => "today".into(),
            age => day(cx, age, false),
        },
        worktree: newest.worktree.clone(),
    })
}

/// What stands between a slower and a faster target when they are sorted by their change.
const STEADY: u64 = 1 << 40;

pub(super) fn item(row: &Row) -> Item {
    let s = &row.speed;
    let sum = |sum: &crate::model::sum::Sum| match sum.unknown() {
        true => Val::Missing,
        false => Val::Num(sum.known),
    };
    Item {
        key: RowKey::target(&s.project, &s.kind, &s.target),
        group: usize::from(!row.is_test()),
        find: format!("{} {} {}", row.project, s.target, s.kind).to_lowercase(),
        vals: vec![
            Val::Text(format!("{} {}", row.project, s.target)),
            Val::Text(s.target.clone()),
            s.usual.map_or(Val::Missing, Val::Num),
            match s.change {
                Change::Slower { by, .. } => Val::Num(STEADY.saturating_add(by)),
                Change::Little {
                    slower: true, by, ..
                } => Val::Num(STEADY.saturating_add(by)),
                Change::Same => Val::Num(STEADY),
                Change::Little { by, .. } | Change::Faster { by, .. } => {
                    Val::Num(STEADY.saturating_sub(by))
                }
                Change::Unknown => Val::Missing,
            },
            Val::Num(s.totals.runs),
            sum(&s.totals.saved_ms),
        ],
    }
}
