//! The memory that the work of a run shares.

use serde::{Deserialize, Serialize};

/// The memory that a run's builds and test processes share, and what one process of it is charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowance {
    pub memory: u64,
    /// The most a test process is charged, whatever its language's size for one. A run charges a
    /// process at most its thread's part of the memory, so its memory never leaves a thread idle
    /// while nothing builds, and its hard limit holds processes that grow past that. One whose
    /// services have memory of their own has none: it runs no more processes than its memory holds
    /// at their full size.
    pub most: Option<u64>,
}

impl Allowance {
    /// What a thread of a run with no measured memory requirement costs.
    pub const THREAD_MEMORY: u64 = 2 << 30;

    /// What a process that may take `each` bytes is charged.
    pub fn charge(&self, each: u64) -> u64 {
        self.most.map_or(each, |most| each.min(most))
    }

    /// The same after the run got `more` bytes for `width` threads in all. A process that counted
    /// for no more than its thread's part still does.
    pub fn raised(self, more: u64, width: u32) -> Self {
        let memory = self.memory.saturating_add(more);
        let part = memory / u64::from(width.max(1));
        let most = self.most.map(|_| part);
        Self { memory, most }
    }

    /// How many processes of `each` bytes run at once on `width` threads.
    pub fn width(&self, width: u32, each: u64) -> u32 {
        let fit = self.memory / self.charge(each).max(1);
        width.min(u32::try_from(fit).unwrap_or(u32::MAX))
    }
}
