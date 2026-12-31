//! How many threads a test program can use, and how many one asks for that starts all its processes
//! on them.

mod filtered;

use fastgate_workspace::config::RunKind;
pub use filtered::pieces;
use std::num::NonZeroU32;
use std::time::Duration;

/// The most threads a ready leaf can use in a parallel run: all there are, unless it runs one test
/// after another, is a command that does not read its number of threads, or is a test tool whose own
/// words limit how many tests it runs at once.
pub fn leaf_width(kind: &RunKind) -> u32 {
    match kind {
        RunKind::Parts(_) => unreachable!("an assigned job is a leaf"),
        RunKind::Suite(suite) if suite.parallel => suite.own_width().unwrap_or(u32::MAX),
        _ if kind.parallel() => u32::MAX,
        _ => 1,
    }
}

/// The most threads a leaf can use when its selection has at most `cases` pieces, and `cases` is
/// `None` when nobody knows. The count it had then says nothing of one that builds first, or of a
/// suite whose own words fix how many workers it starts, because it starts them for one test too.
pub fn useful_width(kind: &RunKind, cases: Option<NonZeroU32>) -> u32 {
    let fixed = kind.suite().and_then(|suite| suite.fixed_processes());
    let tests = cases.filter(|_| kind.bounded_by_cases() && fixed.is_none());
    leaf_width(kind).min(tests.map_or(u32::MAX, NonZeroU32::get))
}

/// A leaf that is ready to start on threads of its own, and what its earlier runs say of it.
pub struct Ready<'a> {
    pub kind: &'a RunKind,
    /// How long a full run of it takes on one thread, as far as its earlier runs tell.
    pub work: Option<Duration>,
    /// Whether that is only the least that it takes.
    pub at_least: bool,
    /// The pieces the filter left, or the most tests that a full run had.
    pub cases: Option<NonZeroU32>,
}

/// Work that runs, and how long its threads are still taken, added up over them. `None` when nobody
/// knows how long that is.
pub struct Held {
    pub left: Option<Duration>,
    /// Whether each of its tests takes a thread of its own as one comes free. Then what it has `left`
    /// is work for the threads that the others leave.
    pub by_test: bool,
}

/// The work that a run still has, which says how many threads a leaf asks the run's table for when it
/// keeps them to its end.
///
/// A run ends soonest when all its leaves end together, so each one asks for its part of the threads
/// by its part of the work: one large suite beside small ones gets nearly all, and of ninety equal
/// ones as many start as there are threads.
pub struct Load {
    width: u32,
    /// What a leaf of which nothing is known counts as: the mean of the others.
    usual: u128,
    all: u128,
    /// The part of it that holds no thread, and takes one for each test as one comes free.
    by_test: u128,
}

impl Load {
    /// The load of a run of `width` threads whose leaves are `ready` or run, which is `held`.
    pub fn of(width: u32, held: &[Held], ready: &[Ready<'_>]) -> Self {
        let works = || {
            let ready = ready.iter().map(|leaf| leaf.work);
            ready.chain(held.iter().map(|held| held.left))
        };
        let known = || works().flatten().map(|work| work.as_nanos());
        let mean = known().sum::<u128>().checked_div(known().count() as u128);
        let usual = mean.unwrap_or(0).max(1);
        let counts = |work: Option<Duration>| work.map_or(usual, |work| work.as_nanos());
        let by_test = held.iter().filter(|held| held.by_test);
        Self {
            width,
            usual,
            all: works().map(counts).sum::<u128>().max(1),
            by_test: by_test.map(|held| counts(held.left)).sum(),
        }
    }

    /// The threads that a leaf may take while others hold `taken`. Tests that take a thread each
    /// always have one.
    pub fn free(&self, taken: u32) -> u32 {
        self.width.saturating_sub(taken.saturating_add(self.kept()))
    }

    /// The thread kept free for tests that take one each when there is more than one thread.
    pub fn kept(&self) -> u32 {
        u32::from(self.by_test > 0 && self.width > 1)
    }

    /// The threads that `leaf` asks for when so many are `free`, or more than there are, so that it
    /// waits in the table's line. `later` are the ready leaves behind it.
    ///
    /// It never starts below half of what it can use, unless it `ends_first`: before any thread in use
    /// comes free, when it takes that many times its usual time. Then nothing is won by a wait.
    pub fn number(
        &self,
        leaf: &Ready<'_>,
        later: &[Ready<'_>],
        free: u32,
        ends_first: impl FnOnce(u32) -> bool,
    ) -> u32 {
        let ceiling = self.ceiling(leaf);
        let least = self.waits_for(leaf);
        if free < least {
            return match free > 0 && ends_first(ceiling.div_ceil(free)) {
                true => free,
                false => least,
            };
        }
        let threads = match self.by_test {
            0 => self.wanted(leaf) + self.spare(leaf, later, free),
            // Those tests also take the threads that a leaf gives back at its end, and a leaf with
            // too few never catches up. So it gets as many as let it end with all the others.
            _ => part(self.width, self.work(leaf), self.all, true).max(self.wanted(leaf)),
        };
        threads.min(ceiling).min(free)
    }

    /// What `leaf` gets of the threads that are left when it and all of `later` that fit beside it have
    /// what they want: its part of them, by its part of the work.
    fn spare(&self, leaf: &Ready<'_>, later: &[Ready<'_>], free: u32) -> u32 {
        let mut spare = free.saturating_sub(self.wanted(leaf));
        let mut work = self.work(leaf);
        for next in later {
            if self.waits_for(next) > spare {
                break;
            }
            let wanted = self.wanted(next);
            spare = spare.saturating_sub(wanted);
            // One that has all it can use takes no more.
            if wanted < self.ceiling(next) {
                work += self.work(next);
            }
        }
        part(spare, self.work(leaf), work, true)
    }

    fn work(&self, leaf: &Ready<'_>) -> u128 {
        leaf.work.map_or(self.usual, |work| work.as_nanos())
    }

    fn ceiling(&self, leaf: &Ready<'_>) -> u32 {
        useful_width(leaf.kind, leaf.cases).min(self.width).max(1)
    }

    /// The threads on which the leaf ends together with all the others: its part of the work that is
    /// ready or runs. A leaf of which nothing is known, or only the least, can be one long test or a
    /// thousand, so it gets at least the square root of the lease. Of 64 threads that is 8: a large one
    /// takes at most 8 times as long as on all of them, and of many small ones at least 8 run at once.
    /// It is never more than half, so that two start on an odd lease too.
    ///
    /// One that never asks for the number starts on any free thread.
    fn wanted(&self, leaf: &Ready<'_>) -> u32 {
        if !leaf.kind.keeps_width() {
            return 1;
        }
        let root = self.width.isqrt();
        let root = root + u32::from(root * root < self.width);
        let unsure = leaf.at_least || leaf.work.is_none();
        let least = if unsure { root.min(self.width / 2) } else { 1 };
        let part = part(self.width, self.work(leaf), self.all, false);
        part.max(least).clamp(1, self.ceiling(leaf))
    }

    /// The fewest threads the leaf waits for: those it wants, but no more than half of what it can
    /// use. Starting on `s` of `c` threads takes at most `c / s` times as long, and nobody knows how
    /// long the wait for more is, so half bounds the loss at twice the time either way.
    fn waits_for(&self, leaf: &Ready<'_>) -> u32 {
        self.wanted(leaf).min(self.ceiling(leaf).div_ceil(2))
    }
}

/// The part of `threads` that `work` has of `all` the work, rounded `up` or down.
fn part(threads: u32, work: u128, all: u128, up: bool) -> u32 {
    let (threads, all) = (u128::from(threads) * work, all.max(1));
    let part = if up {
        threads.div_ceil(all)
    } else {
        threads / all
    };
    u32::try_from(part).unwrap_or(u32::MAX)
}

/// How many test processes a runner starts at once: all of its grant, or one when its tests may not
/// run side by side.
pub fn test_width(parallel: bool, granted: u32) -> u32 {
    if parallel { granted.max(1) } else { 1 }
}

#[cfg(test)]
mod tests;
