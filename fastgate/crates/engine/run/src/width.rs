//! How a lease's threads split across the targets that are ready to start.

use fastgate_workspace::config::RunKind;
use std::collections::BTreeMap;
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

/// The most threads a leaf can use beside `copies` copies of each of its resources. It starts one
/// process for each of a fixed number of copies, so more threads have nothing to do, and a command
/// says with that number that it uses several. The controller of a suite has a copy too, and only
/// waits for its workers.
pub fn width_beside(kind: &RunKind, copies: u32) -> u32 {
    if copies == 1 || kind.one_thread() {
        return leaf_width(kind);
    }
    copies - u32::from(kind.suite().is_some())
}

/// The most threads a leaf can use when a full run of it had at most `cases` tests, and `cases` is
/// `None` when nobody knows. The count it had then says nothing of one that builds first. `copies`
/// is as in [`width_beside`].
pub fn useful_width(kind: &RunKind, copies: u32, cases: Option<NonZeroU32>) -> u32 {
    let tests = cases.filter(|_| kind.bounded_by_cases());
    width_beside(kind, copies).min(tests.map_or(u32::MAX, NonZeroU32::get))
}

/// A leaf that is ready to start, and what its earlier runs say of it.
pub struct Ready<'a, Id> {
    pub id: Id,
    pub kind: &'a RunKind,
    /// How long a full run of it takes on one thread, as far as its earlier runs tell.
    pub work: Option<Duration>,
    /// Whether that is only the least that it takes.
    pub at_least: bool,
    /// The most tests that a full run of it had.
    pub cases: Option<NonZeroU32>,
    /// The copies of each of its resources when their number is fixed, else one.
    pub copies: u32,
    /// The fewest threads it starts on, at least one: the least that a range of copies allows.
    pub least: u32,
}

/// Threads of the lease that are taken, and for how long they still are, added up over them. `None`
/// when nobody knows how long that is.
pub struct Held {
    pub threads: u32,
    pub left: Option<Duration>,
    /// Whether each of its tests takes a thread of its own as one comes free. Then it holds none by
    /// itself, and what it has `left` is work for the threads that the others leave.
    pub by_test: bool,
}

/// One ready leaf as the walk sees it.
struct Leaf<Id> {
    id: Id,
    ceiling: u32,
    least: u32,
    /// Whether its width stays as it starts.
    fixed: bool,
    work: Option<Duration>,
    /// Whether it can take much longer than `work`, or nobody knows that at all.
    unsure: bool,
}

impl<'a, Id> From<Ready<'a, Id>> for Leaf<Id> {
    fn from(ready: Ready<'a, Id>) -> Self {
        let kind = ready.kind;
        Self {
            id: ready.id,
            ceiling: useful_width(kind, ready.copies, ready.cases).max(ready.least),
            least: ready.least,
            fixed: kind.keeps_width(),
            work: ready.work,
            unsure: ready.at_least || ready.work.is_none(),
        }
    }
}

/// How the lease divides over the leaves that are ready and those that run, by their work.
struct Shares {
    width: u32,
    /// What a leaf of which nothing is known counts as: the mean of the others.
    usual: u128,
    all: u128,
    /// The part of it that holds no thread, and takes one for each test as one comes free.
    by_test: u128,
}

impl Shares {
    fn of<Id>(width: u32, leaves: &[Leaf<Id>], held: &[Held]) -> Self {
        let works = || {
            let ready = leaves.iter().map(|leaf| leaf.work);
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

    /// The threads that no leaf gets, because there are tests that take one each.
    fn kept(&self) -> u32 {
        u32::from(self.by_test > 0 && self.width > 1)
    }

    /// Whether the leaf ends on so many threads no later than all the work does on the whole lease.
    fn ends_with_all<Id>(&self, leaf: &Leaf<Id>, threads: u32) -> bool {
        self.work(leaf) * u128::from(self.width) <= self.all * u128::from(threads)
    }

    fn work<Id>(&self, leaf: &Leaf<Id>) -> u128 {
        leaf.work.map_or(self.usual, |work| work.as_nanos())
    }

    /// The threads on which the leaf ends together with all the others: its part of the work that is
    /// ready or runs. A leaf of which nothing is known, or only the least, can be one long test or a
    /// thousand, so it gets at least the square root of the lease. Of 64 threads that is 8: a large one
    /// takes at most 8 times as long as on all of them, and of many small ones at least 8 run at once.
    /// It is never more than half, so that two start on an odd lease too.
    ///
    /// One whose width can grow while it runs starts on any free thread.
    fn wanted<Id>(&self, leaf: &Leaf<Id>) -> u32 {
        if !leaf.fixed {
            return 1;
        }
        let part = u128::from(self.width) * self.work(leaf) / self.all;
        let part = u32::try_from(part).unwrap_or(u32::MAX);
        let root = self.width.isqrt();
        let root = root + u32::from(root * root < self.width);
        let unknown = leaf.unsure.then_some(root.min(self.width / 2));
        part.max(unknown.unwrap_or(1)).clamp(1, leaf.ceiling)
    }

    /// The fewest threads the leaf waits for: those it wants, but no more than half of what it can
    /// use. Starting on `s` of `c` threads takes at most `c / s` times as long, and nobody knows how
    /// long the wait for more is, so half bounds the loss at twice the time either way. A range of
    /// copies starts on no fewer than it allows, or on the whole lease when that is smaller.
    fn waits_for<Id>(&self, leaf: &Leaf<Id>) -> u32 {
        let half = leaf.ceiling.min(self.width).div_ceil(2);
        let least = leaf.least.min(self.width);
        self.wanted(leaf).min(half).max(least)
    }
}

impl<Id> Leaf<Id> {
    /// How many times its usual time the leaf takes at most when it starts on the `spare` threads,
    /// which are too few to wait for no longer. `None` when it cannot start on them at all.
    fn stretch(&self, spare: u32, width: u32) -> Option<u32> {
        let starts = self.fixed && self.least <= spare;
        starts.then(|| self.ceiling.min(width).div_ceil(spare))
    }
}

/// Picks the ready leaves that start now and the width each one gets.
///
/// `width` is the lease's whole width and `held` what is taken of it. A run ends soonest when all
/// its leaves end together, so each one gets its part of the threads by its part of the work: one
/// large suite beside small ones gets nearly all, and of ninety equal ones as many start as there
/// are threads. Each ready leaf, in order, takes its part while the spare width holds it, or what is
/// spare when that is enough to start on. After a miss only jobs that end before more threads come
/// free may pass. The threads that are left then go, one after another, to the chosen leaf that
/// would end last. Without `parallel`, at most one leaf runs at a time.
///
/// Tests that take a thread each always have one, and all that no leaf needs.
///
/// `ends_first` says whether a leaf ends before any thread that is in use comes free, when it takes
/// that many times its usual time. Then nothing is won by a wait, and it starts on fewer threads
/// than it would wait for. It also sees one leaf chosen in this walk: the shortest for a start on
/// fewer threads, else the first.
pub fn split<'a, Id>(
    width: u32,
    held: &[Held],
    parallel: bool,
    ready: impl IntoIterator<Item = Ready<'a, Id>>,
    ends_first: impl Fn(&Id, Option<&Id>, u32) -> bool,
) -> BTreeMap<Id, u32>
where
    Id: Ord + Clone + 'a,
{
    if !parallel && !held.is_empty() {
        return BTreeMap::new();
    }
    let leaves: Vec<Leaf<Id>> = ready.into_iter().map(Leaf::from).collect();
    let shares = Shares::of(width, &leaves, held);
    let taken: u32 = held.iter().map(|held| held.threads).sum();
    let spare = width.saturating_sub(taken.saturating_add(shares.kept()));
    let (mut chosen, spare) = walk(&shares, spare, parallel, &leaves, &ends_first);
    fill(&shares, &leaves, &mut chosen, spare);
    let widths = chosen.into_iter();
    widths
        .map(|(at, threads)| (leaves[at].id.clone(), threads))
        .collect()
}

/// A leaf that the walk chose, by its place among the ready ones, and the threads it gets.
type Chosen = (usize, u32);

/// The leaves the walk chooses, and the width they leave spare.
fn walk<Id>(
    shares: &Shares,
    mut spare: u32,
    parallel: bool,
    leaves: &[Leaf<Id>],
    ends_first: &impl Fn(&Id, Option<&Id>, u32) -> bool,
) -> (Vec<Chosen>, u32) {
    let mut chosen = Vec::<Chosen>::new();
    let mut blocked = false;
    for (at, leaf) in leaves.iter().enumerate() {
        if spare == 0 {
            break;
        }
        let ends = |beside: Option<&Chosen>, times| {
            let beside = beside.map(|&(at, _)| &leaves[at].id);
            ends_first(&leaf.id, beside, times)
        };
        let least = shares.waits_for(leaf);
        if least > spare {
            // Leaves come longest first, so the last one chosen frees its threads first.
            let narrow = leaf.stretch(spare, shares.width);
            if !narrow.is_some_and(|times| ends(chosen.last(), times)) {
                blocked = true;
                continue;
            }
        } else if blocked && !ends(chosen.first(), 1) {
            continue;
        }
        let threads = shares.wanted(leaf).max(least).min(spare);
        spare -= threads;
        chosen.push((at, threads));
        if !parallel {
            break;
        }
    }
    (chosen, spare)
}

/// Gives each spare thread to the leaf that would end last: the one with the most work for each
/// thread it has, of those that can use one more. Tests that take a thread each also take those that
/// a leaf gives back at its end, and a leaf with too few threads never catches up. So beside them it
/// gets as many as let it end with all the others, and no more.
fn fill<Id>(shares: &Shares, leaves: &[Leaf<Id>], chosen: &mut [Chosen], spare: u32) {
    for _ in 0..spare {
        let more = chosen
            .iter_mut()
            .filter(|(at, threads)| *threads < leaves[*at].ceiling)
            // Of equal ones the first.
            .reduce(|last, next| {
                let work =
                    |leaf: &Chosen, times: u32| shares.work(&leaves[leaf.0]) * u128::from(times);
                // `next` has more work for each of its threads.
                match work(next, last.1) > work(last, next.1) {
                    true => next,
                    false => last,
                }
            });
        let Some((at, threads)) = more else { break };
        if shares.by_test > 0 && shares.ends_with_all(&leaves[*at], *threads) {
            break;
        }
        *threads += 1;
    }
}

/// How many test processes a runner starts at once: all of its grant, or one when its tests may not
/// run side by side.
pub fn test_width(parallel: bool, granted: u32) -> u32 {
    if parallel { granted.max(1) } else { 1 }
}

#[cfg(test)]
mod tests;
