//! What the work of a run asks of its table, and what it gets.

use serde::{Deserialize, Serialize};

/// What one piece of work holds of the run: test slots, memory, and the compiler jobs of a build.
/// `again` counts the cases that failed the last time. A `guest` is a case that runs on a core which
/// other work holds and leaves idle.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub slots: u32,
    pub bytes: u64,
    pub jobs: u32,
    pub again: u32,
    pub guest: bool,
    /// This grant went beyond the ordinary slots, including when it was a guest.
    #[serde(skip)]
    pub extra: bool,
    /// For an extra case, how much less it costs on a slot. Its grant still
    /// returns the original bytes, whichever case finishes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saving: Option<u64>,
    /// The extra launches before a native case got its slot. Only its worker keeps this.
    #[serde(skip)]
    pub before: Option<u64>,
    /// The member's launches that hold a slot, with this one, as it got its own. Only its worker
    /// keeps this.
    #[serde(skip)]
    pub at_once: u32,
    /// A failed case gave its slot back after an extra launch.
    #[serde(skip)]
    pub overlapped: bool,
}

/// The cores that worked in the time since the last look, in hundredths of a core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy {
    /// Those that the programs of the run itself kept busy.
    pub run: u32,
    /// Those of the whole machine: other programs, and the servers that the cases wait for.
    pub machine: u32,
    /// The threads that all the runs of the machine share.
    pub usual: u32,
}

/// Work that takes long, so it waits in line for all it needs and then keeps it until it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Long {
    /// A Cargo call of at most `width` compiler jobs, which needs the run's one build turn. It
    /// runs at a low priority beside the cases, so it takes no slot. A call that also runs what it
    /// builds, as one of doctests, takes a slot for each job: at most `slots`, and no less than
    /// half of what the end of the cases could give it.
    Build {
        width: u32,
        slots: u32,
        /// The memory of one compiler job.
        each: u64,
        /// The memory it leaves free, so one case of another target can start beside it.
        beside: u64,
        /// While this is so, a silent target with an earlier place keeps the turn free, because that
        /// one builds first if it asks too.
        yields: bool,
        /// One that takes slots keeps the jobs it starts with.
        grows: Grows,
    },
    /// A suite of another runner, or the run's shared steps: `slots`, and the memory of `processes`
    /// that take at most `each` bytes, or all the run has when that is less.
    Suite {
        slots: u32,
        processes: u32,
        each: u64,
    },
}

/// Whether the jobs of a build can change while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Grows {
    No,
    /// Only its start shows it. So it starts with all that it can get.
    Perhaps,
    Surely,
}

/// What a target would start next. Longer cases rank first among targets on the same turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Next {
    /// A doctest call beside the last cases, with no native case left to take its place.
    Doctest,
    Case {
        /// Whether it failed the last time.
        failed: bool,
        takes: Takes,
    },
    /// The list of a program's cases. It is short, and its cases are unknown until it ends.
    Listing,
}

/// How long a case takes. One that no run has timed may be the longest of all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Takes {
    Millis(u64),
    Unknown,
}

/// What a member of the run asks. A member asks again after [`Answer::Wait`]. `place` is the place
/// of its target in the run's order: the lower goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask<'a> {
    /// The coordinator starts the member, as number `place` of the run, and it may build. It is
    /// silent until it asks for anything.
    Starts { place: u32 },
    /// Whether the member must not run its tests yet, because the config puts another target before
    /// it. It may build and list them meanwhile.
    Holds(bool),
    /// The member waits for another member's build, so it asks for none itself now.
    Quiet,
    /// This member needs a real slot for each launch, even on idle cores.
    OwnSlots,
    /// The room for long work. The first ask puts it in line.
    Long {
        place: u32,
        work: Long,
        /// The run's order lets this suite start before an earlier suite that waits, because it
        /// ends before the room of that one comes free.
        passes: bool,
    },
    /// The long work of the member's worker and every process of it are gone, or it waits no more. The
    /// answer's jobs are the most that a build had.
    LongEnded,
    /// The suite of the member starts its processes one by one and goes on with `slots` of them, each
    /// of at most `each` bytes. The answer's slots are those it may use, and at least one.
    Processes { slots: u32, each: u64 },
    /// Nothing can tell the member's build of other jobs, so it keeps those it has. They are in the
    /// answer.
    Keeps,
    /// The slot and the memory of one launch that takes at most `each` bytes.
    ///
    /// `job` is the memory of a compiler job that would go first and gets the slot when it fits, as a
    /// doctest call does. The target stands in line for the case alone.
    Case {
        /// The count ready at this place, bounded by the member's own limit.
        ready: u32,
        place: u32,
        next: Next,
        each: u64,
        job: Option<u64>,
    },
    /// A launch that was given `room` is gone with every process of it.
    CaseEnded { room: Room },
    /// A proved case failure. Decide whether to retry before another launch takes its place.
    CaseFailed { room: Room },
    /// One pending retry ended or was cancelled.
    Retried,
    /// The member has no launch to start now, so it holds back no other.
    NoCase { place: u32 },
    /// How many threads are in use, as the answer's slots. With `slots`, the run has that many from
    /// now on. More can be in use until enough of the work that holds them ended.
    Width { slots: Option<u32> },
    /// How many cores were busy, when measured. The answer's bytes are the loan the run could use.
    /// With `until`, idle cores allow a refill and up to one more case until that time.
    Look {
        busy: Option<Busy>,
        until: Option<u64>,
    },
    /// The run may borrow so many bytes beside its own memory. The answer's bytes are those of a loan
    /// that its work uses, which can be more until enough of it ended.
    Lent { bytes: u64 },
    /// The coordinator has shown that every process of the member is gone.
    Gone,
    /// The coordinator could not show that, so the member's room never comes back.
    Lost { why: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The asker holds this now. Empty for what only gives back.
    Granted(Room),
    /// Not now.
    Wait(Lack),
}

/// What work that waits needs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lack {
    /// Threads, or its turn.
    Threads,
    /// Memory alone: the threads for it are free.
    Memory,
}
