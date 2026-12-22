//! What the work of a run asks of its table, and what it gets.

use serde::{Deserialize, Serialize};

/// What one piece of work holds of the run: test slots, memory, and the compiler jobs of a build.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(deny_unknown_fields)]
pub(crate) struct Room {
    pub(crate) slots: u32,
    pub(crate) bytes: u64,
    pub(crate) jobs: u32,
}

/// Work that takes long, so it waits in line for all it needs and then keeps it until it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Long {
    /// A Cargo call of at most `width` compiler jobs, which needs the run's one build turn. It
    /// runs at a low priority beside the cases, so it takes no slot, but for the doctests it runs
    /// itself, at most `slots` at once.
    Build {
        width: u32,
        slots: u32,
        /// The memory of one compiler job.
        each: u64,
        /// The memory it leaves free, so one case can start beside it.
        beside: u64,
    },
    /// A suite of another runner, or the run's shared steps: all of `slots`, and the memory of
    /// `processes` that take at most `each` bytes, or all the run has when that is less.
    Suite {
        slots: u32,
        processes: u32,
        each: u64,
    },
}

/// What a member of the run asks. A member asks again after [`Answer::Wait`]. `place` is the place
/// of its target in the run's order: the lower goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask<'a> {
    /// The room for long work. The first ask puts it in line.
    Long {
        place: u32,
        work: Long,
        /// The run's order lets this suite start before an earlier suite that waits, because it
        /// ends before the room of that one comes free.
        passes: bool,
    },
    /// The long work of the member's worker and every process of it are gone, or it waits no more.
    LongEnded,
    /// The slot and the memory of one launch that takes at most `each` bytes.
    ///
    /// `job` is the memory of a compiler job that would go first and gets the slot when it fits, as a
    /// doctest call does. The target stands in line for the case alone.
    Case {
        place: u32,
        each: u64,
        job: Option<u64>,
    },
    /// A launch that was given `bytes` is gone with every process of it.
    CaseEnded { bytes: u64 },
    /// The member has no launch to start now, so it holds back no other.
    NoCase { place: u32 },
    /// The run has this many threads from now on. The answer's slots are what the table could
    /// come down to: no fewer than are held, or than the widest work in line needs.
    Width { slots: u32 },
    /// The coordinator has shown that every process of the member is gone.
    Gone,
    /// The coordinator could not show that, so the member's room never comes back.
    Lost { why: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The asker holds this now. Empty for what only gives back.
    Granted(Room),
    /// Not now.
    Wait,
}
