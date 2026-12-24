//! Adds the store's buckets up into what the page shows: one sum per slot of a graph, per starter
//! and per project, inside the days and the project in view.

use crate::model::look::{Days, Measure};
use crate::widgets::stacks::Spacing;
use fastgate_status::Bucket;
use std::collections::BTreeMap;

/// The sums of some buckets. A part whose count says `unknown` is left out of its sum, so a sum
/// is never larger than what was measured and the reader is told how many are missing.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Sums {
    pub(super) runs: u64,
    pub(super) passed: u64,
    pub(super) failed: u64,
    pub(super) not_run: u64,
    pub(super) interrupted: u64,
    pub(super) whole_ms: u64,
    pub(super) waited_ms: u64,
    pub(super) built_ms: u64,
    pub(super) tested_ms: u64,
    pub(super) parts_unknown: u64,
    pub(super) tests: u64,
    pub(super) tests_unknown: u64,
    pub(super) reused: u64,
    pub(super) saved_ms: u64,
    pub(super) saved_unknown: u64,
    pub(super) cpu_ms: u64,
    pub(super) cpu_unknown: u64,
    /// Peaks are never added up: these are the largest one command reached.
    pub(super) reserved_most: Option<u64>,
    pub(super) reserved_unknown: u64,
    pub(super) peak_most: Option<u64>,
    pub(super) peak_unknown: u64,
    pub(super) waited_memory: u64,
}

impl Sums {
    pub(super) fn add(&mut self, b: &Bucket) {
        self.runs += b.runs;
        self.passed += b.passed;
        self.failed += b.failed;
        self.not_run += b.not_run;
        self.interrupted += b.interrupted;
        self.whole_ms += b.whole_ms;
        self.waited_ms += b.waited_ms;
        self.built_ms += b.built_ms;
        self.tested_ms += b.tested_ms;
        self.parts_unknown += b.parts_unknown;
        self.tests += b.tests;
        self.tests_unknown += b.tests_unknown;
        self.reused += b.reused;
        self.saved_ms += b.saved_ms;
        self.saved_unknown += b.saved_unknown;
        self.cpu_ms += b.cpu_ms;
        self.cpu_unknown += b.cpu_unknown;
        self.reserved_most = most(self.reserved_most, b.reserved_most);
        self.reserved_unknown += b.reserved_unknown;
        self.peak_most = most(self.peak_most, b.peak_most);
        self.peak_unknown += b.peak_unknown;
        self.waited_memory += b.waited_memory;
    }

    pub(super) fn join(&mut self, other: &Sums) {
        let mut b = Bucket::default();
        (b.runs, b.passed, b.failed) = (other.runs, other.passed, other.failed);
        (b.not_run, b.interrupted) = (other.not_run, other.interrupted);
        (b.whole_ms, b.waited_ms) = (other.whole_ms, other.waited_ms);
        (b.built_ms, b.tested_ms, b.parts_unknown) =
            (other.built_ms, other.tested_ms, other.parts_unknown);
        (b.tests, b.tests_unknown) = (other.tests, other.tests_unknown);
        (b.reused, b.saved_ms, b.saved_unknown) =
            (other.reused, other.saved_ms, other.saved_unknown);
        (b.cpu_ms, b.cpu_unknown) = (other.cpu_ms, other.cpu_unknown);
        (b.reserved_most, b.reserved_unknown) = (other.reserved_most, other.reserved_unknown);
        (b.peak_most, b.peak_unknown) = (other.peak_most, other.peak_unknown);
        b.waited_memory = other.waited_memory;
        self.add(&b);
    }

    /// What the measure counts, in its unit: runs, tests, milliseconds or processor
    /// milliseconds. `None` when no run in it recorded the measure.
    pub(super) fn value(&self, measure: Measure) -> Option<u64> {
        let known =
            |unknown: u64, value: u64| (self.runs == 0 || unknown < self.runs).then_some(value);
        match measure {
            Measure::Runs => Some(self.runs),
            Measure::Tests => known(self.tests_unknown, self.tests),
            Measure::Time => Some(self.whole_ms),
            Measure::Cpu => known(self.cpu_unknown, self.cpu_ms),
        }
    }

    /// The runs whose share of the measure is not counted in it.
    pub(super) fn unknown(&self, measure: Measure) -> u64 {
        match measure {
            Measure::Runs | Measure::Time => 0,
            Measure::Tests => self.tests_unknown,
            Measure::Cpu => self.cpu_unknown,
        }
    }

    /// The processor's threads kept busy on average while the runs ran. `None` without a run
    /// whose processor time is known.
    pub(super) fn cores(&self) -> Option<f64> {
        let measured = self.runs.saturating_sub(self.cpu_unknown);
        (measured > 0 && self.whole_ms > 0).then(|| self.cpu_ms as f64 / self.whole_ms as f64)
    }

    pub(super) fn red(&self) -> u64 {
        self.failed + self.interrupted
    }
}

fn most(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// What one slot of a graph covers: hours of today, a day, or seven days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Span {
    /// The hours `from` to `to` of today: one, or a few where the graph has no room for each.
    Hours {
        from: u8,
        to: u8,
    },
    Day(u32),
    /// Days `from` to `to` before today, oldest first.
    Week {
        from: u32,
        to: u32,
    },
}

impl Span {
    /// The days before today that it covers, the newest first.
    pub(super) fn ages(self) -> (u32, u32) {
        match self {
            Self::Hours { .. } => (0, 0),
            Self::Day(age) => (age, age),
            Self::Week { from, to } => (to, from),
        }
    }

    /// Its length, for an average over it.
    pub(super) fn hours(self) -> u32 {
        match self {
            Self::Hours { from, to } => u32::from(to - from) + 1,
            Self::Day(_) => 24,
            Self::Week { from, to } => 24 * (from - to + 1),
        }
    }
}

/// One slot: its sums, and the sums of each part of a bar by its key.
#[derive(Debug, Clone)]
pub(super) struct Slot {
    pub(super) span: Span,
    /// Whether the store has numbers that far back. Without, the slot is missing, not zero.
    pub(super) held: bool,
    pub(super) all: Sums,
    pub(super) starters: BTreeMap<String, Sums>,
    pub(super) projects: BTreeMap<String, Sums>,
}

/// The slots of the days in view: hours for today, a few together where each hour's bar would
/// touch its neighbour in `cells`; days while their bars fit with a gap between two; else weeks.
pub(super) fn spans((days, count): (Days, u32), cells: u16, hour_now: u8) -> Vec<Span> {
    let fit = usize::try_from(count).is_ok_and(|count| Spacing::fits(count, cells));
    match days {
        Days::Today => hours(cells, hour_now),
        _ if fit => (0..count).rev().map(Span::Day).collect(),
        _ => {
            let weeks = count.div_ceil(7);
            (0..weeks)
                .rev()
                .map(|w| Span::Week {
                    from: (7 * w + 6).min(count - 1),
                    to: 7 * w,
                })
                .collect()
        }
    }
}

/// Fills the slots from the buckets of one project, or all when `project` is `None`.
pub(super) fn slots(
    spans: &[Span],
    (hours, days): (&[Bucket], &[Bucket]),
    project: Option<&str>,
    oldest: Option<u32>,
) -> Vec<Slot> {
    let mut slots: Vec<Slot> = spans
        .iter()
        .map(|span| Slot {
            span: *span,
            held: oldest.is_some_and(|oldest| span.ages().0 <= oldest),
            all: Sums::default(),
            starters: BTreeMap::new(),
            projects: BTreeMap::new(),
        })
        .collect();
    let shown = |b: &&Bucket| project.is_none_or(|p| b.project == p);
    let by_hour = matches!(spans.first(), Some(Span::Hours { .. }));
    let buckets = if by_hour { hours } else { days };
    for b in buckets.iter().filter(shown) {
        let found = slots.iter_mut().find(|s| holds(s.span, b));
        if let Some(slot) = found {
            slot.all.add(b);
            slot.starters.entry(b.starter.clone()).or_default().add(b);
            slot.projects.entry(b.project.clone()).or_default().add(b);
            // A slot with a command in it has numbers, whatever the oldest says.
            slot.held = true;
        }
    }
    slots
}

/// Today's hours up to `hour_now`, each alone, or in the fewest hours together that let the bars
/// stand apart in `cells`.
fn hours(cells: u16, hour_now: u8) -> Vec<Span> {
    let count = usize::from(hour_now) + 1;
    let each = (1..=count)
        .find(|n| Spacing::fits(count.div_ceil(*n), cells))
        .unwrap_or(count);
    let each = u8::try_from(each).unwrap_or(u8::MAX);
    (0..=hour_now)
        .step_by(usize::from(each))
        .map(|from| Span::Hours {
            from,
            to: from.saturating_add(each - 1).min(hour_now),
        })
        .collect()
}

fn holds(span: Span, b: &Bucket) -> bool {
    match span {
        Span::Hours { from, to } => b.age == 0 && b.hour.is_some_and(|h| (from..=to).contains(&h)),
        Span::Day(age) => b.age == age && b.hour.is_none(),
        Span::Week { from, to } => (to..=from).contains(&b.age) && b.hour.is_none(),
    }
}

/// The sums of the days `from` to `to` before today, by starter, of one project or all.
pub(super) fn range(
    days: &[Bucket],
    (from, to): (u32, u32),
    project: Option<&str>,
) -> (Sums, BTreeMap<String, Sums>) {
    let mut all = Sums::default();
    let mut starters: BTreeMap<String, Sums> = BTreeMap::new();
    let inside = |b: &&Bucket| {
        (from..=to).contains(&b.age) && b.hour.is_none() && project.is_none_or(|p| b.project == p)
    };
    for b in days.iter().filter(inside) {
        all.add(b);
        starters.entry(b.starter.clone()).or_default().add(b);
    }
    (all, starters)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(age: u32, hour: Option<u8>, starter: &str, runs: u64) -> Bucket {
        Bucket {
            age,
            hour,
            starter: starter.into(),
            project: "harbor".into(),
            runs,
            passed: runs,
            whole_ms: 1000 * runs,
            ..Bucket::default()
        }
    }

    fn of(days: Days) -> (Days, u32) {
        (days, days.count())
    }

    #[test]
    fn a_day_before_the_oldest_is_missing_and_one_after_is_zero() {
        let days = [bucket(1, None, "Codex", 2)];
        let spans = spans(of(Days::Week), 100, 9);
        let slots = slots(&spans, (&[], &days), None, Some(3));
        let held: Vec<bool> = slots.iter().map(|s| s.held).collect();
        assert_eq!(held, [false, false, false, true, true, true, true]);
        assert_eq!(slots[5].all.runs, 2);
        assert_eq!(slots[6].all.value(Measure::Runs), Some(0));
    }

    #[test]
    fn today_is_by_hour_and_90_days_fall_into_weeks_when_narrow() {
        let hours = [bucket(0, Some(9), "person", 3)];
        let today = spans(of(Days::Today), 100, 9);
        assert_eq!(today.len(), 10);
        let slots = slots(&today, (&hours, &[]), None, Some(0));
        assert_eq!(slots[9].all.runs, 3);
        let kept = spans((Days::Kept, 90), 60, 9);
        assert_eq!(kept.len(), 13);
        assert_eq!(kept.last(), Some(&Span::Week { from: 6, to: 0 }));
        assert_eq!(kept.first(), Some(&Span::Week { from: 89, to: 84 }));
    }

    #[test]
    fn hours_and_days_too_many_to_stand_apart_are_taken_together() {
        // 24 hours need 47 cells to stand apart; in 20 they go three at a time.
        let narrow = spans(of(Days::Today), 20, 23);
        assert_eq!(narrow.len(), 8);
        assert_eq!(narrow[0], Span::Hours { from: 0, to: 2 });
        assert_eq!(narrow[7], Span::Hours { from: 21, to: 23 });
        assert_eq!(spans(of(Days::Today), 47, 23).len(), 24);
        // An hour still running stays in the last slot, which may be short.
        assert_eq!(
            spans(of(Days::Today), 20, 22).last(),
            Some(&Span::Hours { from: 21, to: 22 })
        );
        // 30 days need 59 cells; in 58 they fall into weeks.
        assert_eq!(spans(of(Days::Month), 59, 9).len(), 30);
        assert!(matches!(
            spans(of(Days::Month), 58, 9)[0],
            Span::Week { .. }
        ));
    }

    #[test]
    fn an_unknown_count_is_not_a_zero() {
        let mut b = bucket(0, None, "Codex", 2);
        (b.tests_unknown, b.cpu_unknown) = (2, 2);
        let mut sums = Sums::default();
        sums.add(&b);
        assert_eq!(sums.value(Measure::Tests), None);
        assert_eq!(sums.value(Measure::Cpu), None);
        assert_eq!(sums.cores(), None);
    }
}
