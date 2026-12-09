//! The numbers a history gives: the newest time, the one before it, the median and the 95th
//! percentile. Pure, so it is tested without a store.

use serde::Serialize;
use std::time::Duration;

/// A summary of one target's or case's times, in milliseconds for people and JSON alike.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stats {
    /// How many timed runs the history holds.
    pub runs: usize,
    pub last_ms: f64,
    /// The run before the newest, to show how the time changed.
    pub previous_ms: Option<f64>,
    pub p50_ms: f64,
    pub p95_ms: f64,
}

impl Stats {
    /// The summary of `newest_first`, or `None` when it holds no time.
    pub fn of(newest_first: &[Duration]) -> Option<Self> {
        let last = *newest_first.first()?;
        let mut sorted = newest_first.to_vec();
        sorted.sort();
        Some(Self {
            runs: newest_first.len(),
            last_ms: ms(last),
            previous_ms: newest_first.get(1).copied().map(ms),
            p50_ms: ms(percentile(&sorted, 50)),
            p95_ms: ms(percentile(&sorted, 95)),
        })
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The `p`th percentile of `sorted` by the nearest-rank method: the smallest value with at least
/// `p` percent of the values at or below it. Zero for an empty list.
pub fn percentile(sorted: &[Duration], p: u32) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let n = sorted.len();
    let rank = (usize::try_from(p).unwrap_or(100) * n).div_ceil(100).max(1);
    sorted[rank.min(n) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(secs: &[u64]) -> Vec<Duration> {
        secs.iter().map(|&x| Duration::from_secs(x)).collect()
    }

    #[test]
    fn nearest_rank_percentiles() {
        let sorted = s(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(percentile(&sorted, 50), Duration::from_secs(5));
        assert_eq!(percentile(&sorted, 95), Duration::from_secs(10));
        assert_eq!(percentile(&s(&[7]), 95), Duration::from_secs(7));
        assert_eq!(percentile(&[], 50), Duration::ZERO);
    }

    #[test]
    fn stats_keep_the_newest_and_the_one_before() {
        let st = Stats::of(&s(&[3, 1, 2])).expect("three runs");
        assert_eq!(st.runs, 3);
        assert_eq!(st.last_ms, 3000.0);
        assert_eq!(st.previous_ms, Some(1000.0));
        assert_eq!(st.p50_ms, 2000.0);
        assert!(Stats::of(&[]).is_none());
    }
}
