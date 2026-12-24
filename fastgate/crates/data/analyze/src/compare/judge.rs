//! When a difference is one: the only place that says so, for every view that compares.
//!
//! The rule: each side has at least [`FEW`] runs, and the middle run of each side lies outside the
//! usual spread of the other one. The usual spread goes from the lowest run to the highest, without
//! the lowest and the highest tenth. Everything else is no clear difference.

use crate::numbers::middle_at;
use serde::Serialize;
use std::cmp::Ordering;

/// Fewer runs than this on a side show no clear difference, however far apart they are.
pub const FEW: usize = 5;

/// One number over the runs of one side.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Side {
    /// How many runs know the number, and how many do not.
    pub runs: usize,
    pub unknown: usize,
    /// `None` when no run knows it.
    pub middle: Option<f64>,
    /// The usual spread.
    pub low: Option<f64>,
    pub high: Option<f64>,
}

impl Side {
    pub(crate) fn of(values: impl IntoIterator<Item = Option<f64>>) -> Self {
        let mut unknown = 0;
        let mut known: Vec<f64> = (values.into_iter())
            .inspect(|value| unknown += usize::from(value.is_none()))
            .flatten()
            .collect();
        known.sort_by(f64::total_cmp);
        let (runs, out) = (known.len(), known.len() / 10);
        Self {
            runs,
            unknown,
            middle: middle_at(runs).map(|at| known[at]),
            low: known.get(out).copied(),
            high: known.iter().rev().nth(out).copied(),
        }
    }

    /// Whether `value` lies in the usual spread.
    fn holds(&self, value: f64) -> bool {
        (self.low.zip(self.high)).is_some_and(|(low, high)| (low..=high).contains(&value))
    }

    /// How far apart its ends are.
    fn width(&self) -> Option<f64> {
        Some(self.high? - self.low?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Less,
    More,
    NoClearDifference,
    /// No clear difference, because too few runs know the number.
    TooFewRuns,
}

impl Verdict {
    /// Of two single runs, which have no spread of their own: they differ clearly when they are
    /// further apart than the usual spread of the runs like them is wide.
    pub(super) fn of_two(was: Option<f64>, is: Option<f64>, usual: &Side) -> Self {
        match was.zip(is).zip(usual.width()) {
            _ if usual.runs < FEW => Self::TooFewRuns,
            Some(((was, is), width)) if (is - was).abs() > width => Self::of(is.total_cmp(&was)),
            _ => Self::NoClearDifference,
        }
    }

    fn of(order: Ordering) -> Self {
        match order {
            Ordering::Less => Self::Less,
            Ordering::Greater => Self::More,
            Ordering::Equal => Self::NoClearDifference,
        }
    }

    pub fn is_clear(self) -> bool {
        matches!(self, Self::Less | Self::More)
    }

    /// `24% less`, `31% more`, `3.2 times as much`, or that there is no clear difference, and
    /// whether a clear one can be a wait for others. `by` is as [`Change::by`].
    pub fn said(self, by: Option<f64>, can_be_waiting: bool) -> String {
        let wait = if can_be_waiting {
            ", can be a wait"
        } else {
            ""
        };
        format!("{}{wait}", self.differs(by))
    }

    fn differs(self, by: Option<f64>) -> String {
        let word = |by: f64| if by < 0.0 { "less" } else { "more" };
        match self {
            Self::NoClearDifference => "no clear difference".to_owned(),
            Self::TooFewRuns => "no clear difference (too few runs)".to_owned(),
            Self::Less | Self::More => match by {
                None => "more".to_owned(),
                Some(by) if by >= 1.0 => format!("{:.1} times as much", by + 1.0),
                Some(by) if by.abs() < 0.01 => format!("{:.1}% {}", by.abs() * 100.0, word(by)),
                Some(by) => format!("{:.0}% {}", by.abs() * 100.0, word(by)),
            },
        }
    }
}

/// One number on both sides, and whether it differs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub before: Side,
    pub after: Side,
    /// How much more the middle is after than before, as a part of it: -0.25 is a quarter less.
    pub by: Option<f64>,
    pub verdict: Verdict,
    /// A clear difference can be a wait for others: the slower side does not say what it waited, or
    /// its waits for the database broker are long enough.
    pub can_be_waiting: bool,
}

impl Change {
    pub(crate) fn between(before: Side, after: Side) -> Self {
        let middles = before.middle.zip(after.middle);
        let verdict = match middles {
            _ if before.runs.min(after.runs) < FEW => Verdict::TooFewRuns,
            Some((was, is)) if !before.holds(is) && !after.holds(was) => {
                Verdict::of(is.total_cmp(&was))
            }
            _ => Verdict::NoClearDifference,
        };
        Self {
            by: middles.and_then(|(was, is)| more_by(was, is)),
            before,
            after,
            verdict,
            can_be_waiting: false,
        }
    }

    /// The difference in words, as [`Verdict::said`].
    pub fn said(&self) -> String {
        self.verdict.said(self.by, self.can_be_waiting)
    }

    /// What a clear change comes to over the runs after it: below zero for less. Zero for one that
    /// is not clear.
    pub fn over_the_runs(&self) -> f64 {
        match self.before.middle.zip(self.after.middle) {
            Some((was, is)) if self.verdict.is_clear() => (is - was) * count(self.after.runs),
            _ => 0.0,
        }
    }
}

/// `None` for a part of nothing.
pub(super) fn more_by(was: f64, is: f64) -> Option<f64> {
    (was > 0.0).then(|| is / was - 1.0)
}

#[allow(clippy::cast_precision_loss)]
fn count(runs: usize) -> f64 {
    runs as f64
}
