//! How long targets take: the middle, the slow end, and the change against the days before.

use crate::model::totals::{Range, Totals, is};
use fastgate_status::{Commands, Spread, TargetDay};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Fewer values than this say nothing about what is usual.
pub(crate) const ENOUGH: usize = 3;

/// The value that `percent` of the sorted values do not pass, by nearest rank.
fn rank(values: &[u64], percent: usize) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let place = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(place - 1).copied()
}

/// The middle one by nearest rank. `None` under 3 values.
pub(crate) fn middle(values: &[u64]) -> Option<u64> {
    (values.len() >= ENOUGH).then(|| rank(values, 50))?
}

/// 19 in 20 are faster. `None` under 3 values.
pub(crate) fn slow(values: &[u64]) -> Option<u64> {
    (values.len() >= ENOUGH).then(|| rank(values, 95))?
}

/// [`middle`] of the times a spread counts.
pub(crate) fn spread_middle(times: &Spread) -> Option<u64> {
    (times.count() >= ENOUGH as u64).then(|| times.rank(50))?
}

/// [`slow`] of the times a spread counts.
fn spread_slow(times: &Spread) -> Option<u64> {
    (times.count() >= ENOUGH as u64).then(|| times.rank(95))?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Slower {
        by: u64,
        pct: u32,
    },
    Faster {
        by: u64,
        pct: u32,
    },
    /// 5 % or more, but under a second: worth a word and no mark, because two runs of the same
    /// code can differ by that much.
    Little {
        slower: bool,
        by: u64,
        pct: u32,
    },
    /// Under 5 %.
    Same,
    Unknown,
}

impl Change {
    /// Far enough from usual to mark one run among many.
    pub(crate) fn stands_out(self) -> bool {
        matches!(self, Self::Slower { pct: 25.., .. })
    }

    /// `+0.5s`, `-12s`: the change without a mark or a judgement. `None`: there is none to name.
    pub(crate) fn plain(self) -> Option<String> {
        match self {
            Self::Slower { by, .. } => Some(format!("+{}", crate::fmt::took(by))),
            Self::Faster { by, .. } => Some(format!("-{}", crate::fmt::took(by))),
            Self::Little { slower, by, .. } => {
                let sign = if slower { '+' } else { '-' };
                Some(format!("{sign}{}", part_of_a_second(by)))
            }
            Self::Same | Self::Unknown => None,
        }
    }
}

/// A time under a second as a share of one, `0.5s`, because it stands beside times in seconds.
/// It never says `1.0s`: the limit for a mark is a whole second.
fn part_of_a_second(ms: u64) -> String {
    match ms {
        0..100 => format!("{ms}ms"),
        _ => format!("0.{}s", ((ms + 50) / 100).min(9)),
    }
}

pub(crate) fn change(now: Option<u64>, before: Option<u64>) -> Change {
    let (Some(now), Some(before @ 1..)) = (now, before) else {
        return Change::Unknown;
    };
    let by = now.abs_diff(before);
    let share = by as f64 / before as f64 * 100.0;
    let pct = share.round() as u32;
    match () {
        () if share < 5.0 || by == 0 => Change::Same,
        () if by < 1_000 => Change::Little {
            slower: now > before,
            by,
            pct,
        },
        () if now > before => Change::Slower { by, pct },
        () => Change::Faster { by, pct },
    }
}

/// How one target, or one check, did in a range.
pub(crate) struct SpeedRow {
    pub(crate) project: String,
    pub(crate) kind: String,
    pub(crate) target: String,
    /// How many whole passes the range holds. Under 3 there is no usual time.
    pub(crate) whole_runs: usize,
    pub(crate) usual: Option<u64>,
    pub(crate) slow: Option<u64>,
    pub(crate) before: Option<u64>,
    pub(crate) change: Change,
    /// The last 7 days, oldest first: that day's middle time. `None`: no whole run that day.
    pub(crate) week: [Option<u64>; 7],
    pub(crate) totals: Totals,
    pub(crate) totals_before: Totals,
}

/// What one pass over the days gathers for one target.
#[derive(Default)]
struct Gathered {
    now: Spread,
    before: Spread,
    week: [Spread; 7],
    totals: Totals,
    totals_before: Totals,
}

/// Every target that ran or was reused in the range. Tests first, then checks. In each the
/// slowest usual time first, then those without one.
pub(crate) fn speed_rows(c: &Commands, project: Option<&str>, range: Range) -> Vec<SpeedRow> {
    let mut by: BTreeMap<(&str, &str, &str), Gathered> = BTreeMap::new();
    for d in c.targets.iter().filter(|d| is(project, &d.project)) {
        let key = (d.project.as_str(), d.kind.as_str(), d.target.as_str());
        gather(by.entry(key).or_default(), d, range);
    }
    let mut rows: Vec<SpeedRow> = by
        .into_iter()
        .filter(|(_, g)| g.totals.runs + g.totals.reused > 0)
        .map(|((project, kind, target), g)| row(project, kind, target, g))
        .collect();
    // The sort keeps the order of names among equals, so rows never swap by chance.
    rows.sort_by_key(|r| (r.kind != "test", r.usual.is_none(), Reverse(r.usual)));
    rows
}

fn gather(g: &mut Gathered, d: &TargetDay, range: Range) {
    if range.window().holds(d.age) {
        g.now.add(&d.full);
        g.totals.add(d);
    }
    if range.before().holds(d.age) {
        g.before.add(&d.full);
        g.totals_before.add(d);
    }
    put_day(&mut g.week, d);
}

/// The day's whole passes into its place among `days`, the oldest first and today last.
fn put_day(days: &mut [Spread], d: &TargetDay) {
    let place = days.len().checked_sub(1 + d.age as usize);
    if let Some(day) = place.and_then(|i| days.get_mut(i)) {
        day.add(&d.full);
    }
}

/// Each day's middle time of a whole pass, the oldest first. `None`: no whole pass that day.
fn middles<const N: usize>(days: [Spread; N]) -> [Option<u64>; N] {
    days.map(|day| day.rank(50))
}

/// One target's middle time of a whole pass on each of the last `N` days, the oldest first, as
/// Speed's strip draws its week.
pub(crate) fn daily<const N: usize>(
    c: &Commands,
    (project, kind, target): (&str, &str, &str),
) -> [Option<u64>; N] {
    let mut days: [Spread; N] = std::array::from_fn(|_| Spread::default());
    let same = |d: &&TargetDay| d.project == project && d.kind == kind && d.target == target;
    for d in c.targets.iter().filter(same) {
        put_day(&mut days, d);
    }
    middles(days)
}

fn row(project: &str, kind: &str, target: &str, g: Gathered) -> SpeedRow {
    let (usual, before) = (spread_middle(&g.now), spread_middle(&g.before));
    SpeedRow {
        project: project.to_owned(),
        kind: kind.to_owned(),
        target: target.to_owned(),
        whole_runs: usize::try_from(g.now.count()).unwrap_or(usize::MAX),
        usual,
        slow: spread_slow(&g.now),
        before,
        change: change(usual, before),
        week: middles(g.week),
        totals: g.totals,
        totals_before: g.totals_before,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_runs_are_too_few_to_call_a_time_usual() {
        assert_eq!(middle(&[1, 2]), None);
        assert_eq!(middle(&[9, 1, 5]), Some(5));
        assert_eq!(middle(&[4, 1, 3, 2]), Some(2), "a run that happened");
        assert_eq!(slow(&[1, 2]), None);
        let hundred: Vec<u64> = (1..=100).collect();
        assert_eq!(slow(&hundred), Some(95));
        assert_eq!(slow(&[3, 1, 2]), Some(3));
    }

    #[test]
    fn a_change_under_a_second_is_named_and_not_marked() {
        let s = |n: u64| Some(n * 1_000);
        assert_eq!(
            change(s(172), s(131)),
            Change::Slower {
                by: 41_000,
                pct: 31
            }
        );
        assert_eq!(change(s(94), s(100)), Change::Faster { by: 6_000, pct: 6 });
        assert_eq!(change(s(104), s(100)), Change::Same, "under 5 %");
        let little = change(Some(1_900), Some(1_000));
        let (by, pct) = (900, 90);
        assert_eq!(
            little,
            Change::Little {
                slower: true,
                by,
                pct
            }
        );
        assert!(!little.stands_out());
        assert_eq!(little.plain().as_deref(), Some("+0.9s"));
        let said = |now, before| change(Some(now), Some(before)).plain();
        assert_eq!(said(2_300, 1_800).as_deref(), Some("+0.5s"));
        assert_eq!(said(1_000, 1_999).as_deref(), Some("-0.9s"), "never 1.0s");
        assert_eq!(said(60, 40).as_deref(), Some("+20ms"));
        assert_eq!(said(100, 100), None);
        assert!(change(s(125), s(100)).stands_out());
        assert!(!change(s(124), s(100)).stands_out());
        assert_eq!(change(s(1), None), Change::Unknown);
        assert_eq!(change(s(1), Some(0)), Change::Unknown);
    }
}
