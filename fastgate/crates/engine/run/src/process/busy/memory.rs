//! The memory a target's slice held on average while it ran, page cache included, as its peak
//! counts it. Each reading stands for the time until the next one.

use super::Reading;
use std::time::{Duration, Instant};

/// How often the memory is read, once a cgroup has been there this long. Before that every sample
/// reads it, because a target that ends within a second would else keep only what it held at its
/// start.
const EVERY: Duration = Duration::from_secs(1);

/// The mean of the memory read, with the time it covers as its weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Average {
    byte_nanos: u128,
    /// Never zero.
    nanos: u128,
}

impl Average {
    pub fn bytes(self) -> u64 {
        u64::try_from(self.byte_nanos / self.nanos).unwrap_or(u64::MAX)
    }
}

/// Two passes of one target, or its parts, that ran one after another: the mean over both,
/// weighted by time. Unknown when one of them is.
pub fn both(a: Option<Average>, b: Option<Average>) -> Option<Average> {
    let (a, b) = (a?, b?);
    Some(Average {
        byte_nanos: a.byte_nanos.saturating_add(b.byte_nanos),
        nanos: a.nanos.saturating_add(b.nanos),
    })
}

/// The readings of one span. Times are passed in, so it is tested on a fake clock.
#[derive(Debug, Default)]
pub struct Held {
    /// When the cgroup there now was first seen.
    since: Option<Instant>,
    /// The last time the memory was asked for.
    asked: Option<Instant>,
    /// The last reading and when it was taken.
    last: Option<(Instant, u64)>,
    byte_nanos: u128,
    nanos: u128,
}

impl Held {
    /// One sample at `at`. `read` is asked only when a reading is due. No time without a cgroup
    /// counts, and none after a read that failed.
    pub fn add(&mut self, at: Instant, cgroup: Reading, read: impl FnOnce() -> Option<u64>) {
        if cgroup == Reading::Absent {
            self.weigh(at);
            (self.since, self.asked) = (None, None);
            return;
        }
        let since = *self.since.get_or_insert(at);
        let passed = |from: Instant| at.saturating_duration_since(from) >= EVERY;
        if passed(since) && !self.asked.is_none_or(passed) {
            return;
        }
        self.weigh(at);
        self.asked = Some(at);
        self.last = read().map(|bytes| (at, bytes));
    }

    /// Counts the last reading for the time up to `at`.
    fn weigh(&mut self, at: Instant) {
        if let Some((from, bytes)) = self.last.take() {
            let nanos = at.saturating_duration_since(from).as_nanos();
            self.nanos = self.nanos.saturating_add(nanos);
            self.byte_nanos = self
                .byte_nanos
                .saturating_add(u128::from(bytes).saturating_mul(nanos));
        }
    }

    /// The mean of the span that ends at `at`, or `None` when no reading covers any of it.
    pub fn average(mut self, at: Instant) -> Option<Average> {
        self.weigh(at);
        (self.nanos > 0).then_some(Average {
            byte_nanos: self.byte_nanos,
            nanos: self.nanos,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THERE: Reading = Reading::Usec(0);

    /// Adds samples of `(ms, cgroup, memory)` and gives the mean of the span that ends at `end`,
    /// with how often the memory was read.
    fn mean(samples: &[(u64, Reading, Option<u64>)], end: u64) -> (Option<Average>, usize) {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut held = Held::default();
        let mut reads = 0;
        for &(ms, cgroup, memory) in samples {
            held.add(at(ms), cgroup, || {
                reads += 1;
                memory
            });
        }
        (held.average(at(end)), reads)
    }

    #[test]
    fn each_reading_counts_for_the_time_until_the_next() {
        // 100 bytes for a second, then 400 for three.
        let samples = [(0, THERE, Some(100)), (1_000, THERE, Some(400))];
        let (average, _) = mean(&samples, 4_000);
        assert_eq!(average.map(Average::bytes), Some(325));
    }

    #[test]
    fn the_memory_is_read_on_every_sample_for_a_second_and_then_once_a_second() {
        let samples: Vec<_> = (0..=50).map(|n| (n * 100, THERE, Some(7))).collect();
        let (average, reads) = mean(&samples, 5_000);
        assert_eq!(average.map(Average::bytes), Some(7));
        // Ten in the first second, then at 1.9, 2.9, 3.9 and 4.9 s.
        assert_eq!(reads, 10 + 4);
    }

    #[test]
    fn a_short_target_keeps_more_than_what_it_held_at_its_start() {
        let samples = [(0, THERE, Some(0)), (100, THERE, Some(900))];
        let (average, _) = mean(&samples, 300);
        assert_eq!(average.map(Average::bytes), Some(600));
    }

    #[test]
    fn time_with_no_cgroup_and_after_a_failed_read_is_left_out() {
        let samples = [
            (0, Reading::Absent, None),
            (100, THERE, Some(50)),
            (200, THERE, None),
            (300, THERE, Some(150)),
            (400, Reading::Absent, None),
        ];
        let (average, reads) = mean(&samples, 9_000);
        assert_eq!(average.map(Average::bytes), Some(100));
        assert_eq!(reads, 3, "nothing is read where no cgroup is");
    }

    #[test]
    fn a_span_with_no_reading_is_unknown_never_zero() {
        assert_eq!(mean(&[], 1_000).0, None);
        assert_eq!(mean(&[(0, Reading::Absent, None)], 1_000).0, None);
        assert_eq!(mean(&[(0, Reading::Unknown, None)], 1_000).0, None);
        assert_eq!(mean(&[(500, THERE, Some(9))], 500).0, None, "no time");
    }

    #[test]
    fn two_spans_join_by_time_and_by_unknown_when_one_is() {
        let (short, _) = mean(&[(0, THERE, Some(1_000))], 1_000);
        let (long, _) = mean(&[(0, THERE, Some(200))], 3_000);
        assert_eq!(both(short, long).map(Average::bytes), Some(400));
        assert_eq!(both(short, None), None);
        assert_eq!(both(None, long), None);
    }
}
