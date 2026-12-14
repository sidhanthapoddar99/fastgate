//! How fast a workload runs at each width, from the recent run that kept the most threads busy.

use serde::{Deserialize, Serialize};

/// One measured run: its wall time, and the threads it kept busy on average, in thousandths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pace {
    pub wall_ms: u64,
    pub millithreads: u32,
}

impl Pace {
    /// `None` for a run too short to measure, or one that used no CPU.
    pub fn new(wall_ms: u64, cpu_usec: u64) -> Option<Self> {
        let busy = cpu_usec.checked_div(wall_ms)?;
        (busy > 0).then(|| Self {
            wall_ms,
            millithreads: u32::try_from(busy).unwrap_or(u32::MAX),
        })
    }

    /// Whether a run on `threads` would leave more than a fifth of them idle.
    pub fn leaves_idle(self, threads: u32) -> bool {
        u64::from(self.millithreads) * 5 < u64::from(threads) * 4_000
    }

    /// How many runs like this one it takes to keep `threads` busy, at least one.
    pub fn runs_to_fill(self, threads: u32) -> u32 {
        u32::try_from((u64::from(threads) * 1_000).div_ceil(u64::from(self.millithreads).max(1)))
            .unwrap_or(u32::MAX)
            .max(1)
    }

    /// The wall time on `threads`: as measured while they cover what it keeps busy, and longer in
    /// proportion below that.
    pub fn wall_at(self, threads: u32) -> u64 {
        let given = u128::from(threads.max(1)) * 1_000;
        let wall = u128::from(self.wall_ms) * u128::from(self.millithreads) / given;
        u64::try_from(wall).unwrap_or(u64::MAX).max(self.wall_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pace_holds_down_to_the_threads_it_keeps_busy() {
        // 113 s of CPU in 26.8 s keeps 4.2 threads busy.
        let pace = Pace::new(26_800, 113_000_000).expect("measured");
        assert_eq!(pace.millithreads, 4_216);
        assert!(pace.leaves_idle(8));
        assert!(!pace.leaves_idle(5));
        assert_eq!(pace.runs_to_fill(8), 2);
        assert_eq!(pace.runs_to_fill(1), 1);
        assert_eq!(pace.wall_at(8), 26_800);
        assert_eq!(pace.wall_at(5), 26_800);
        assert_eq!(pace.wall_at(2), 56_494);
        assert_eq!(Pace::new(0, 5), None);
        assert_eq!(Pace::new(10, 0), None);
    }
}
