//! How a lease's threads split across the targets that are ready to start.

use fastgate_workspace::config::RunKind;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// The most threads a ready leaf can use in a parallel run: all there are, unless it runs one test
/// after another or is a command that does not read its number of threads.
pub fn leaf_width(kind: &RunKind) -> u32 {
    match kind {
        RunKind::Parts(_) => unreachable!("an assigned job is a leaf"),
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
    /// The cores it kept busy on average, for a leaf whose work is done by a service beside it.
    pub share: Option<NonZeroU32>,
    /// The most tests that a full run of it had.
    pub cases: Option<NonZeroU32>,
    /// The copies of each of its resources when their number is fixed, else one.
    pub copies: u32,
    /// The fewest threads it starts on, at least one: the least that a range of copies allows.
    pub least: u32,
}

/// One ready leaf as the walk sees it.
struct Leaf<Id> {
    id: Id,
    command: bool,
    max: u32,
    ceiling: u32,
    least: u32,
    /// Whether its width stays as it starts.
    fixed: bool,
}

impl<'a, Id> From<Ready<'a, Id>> for Leaf<Id> {
    fn from(ready: Ready<'a, Id>) -> Self {
        let kind = ready.kind;
        let ceiling = useful_width(kind, ready.copies, ready.cases).max(ready.least);
        Self {
            id: ready.id,
            max: ready
                .share
                .map_or(ceiling, |cores| ceiling.min(cores.get())),
            ceiling,
            least: ready.least,
            fixed: kind.keeps_width(),
            command: matches!(kind, RunKind::Command { .. } | RunKind::PerFile(_)),
        }
    }
}

impl<Id> Leaf<Id> {
    /// The fewest threads the leaf waits for, within the lease: half of what it can use when its
    /// width cannot grow once it starts, else one. Starting on `s` of `c` threads stretches the part
    /// that cannot grow by `c / s`, and the wait for more threads is unknown, so half bounds the loss
    /// at twice the time either way. A fixed leaf's half never comes from a measured share, because
    /// its share was measured on the threads it last got: a run on one thread would hold every later
    /// one there. A range of copies starts on no fewer than it allows, or on the whole lease when
    /// that is smaller.
    fn least(&self, width: u32) -> u32 {
        let half = self.ceiling.min(width).div_ceil(2);
        let min = if self.fixed { half } else { 1 };
        min.max(self.least.min(width))
    }

    /// How many times its usual time the leaf takes at most when it starts on the `spare` threads,
    /// which are too few to wait for no longer. `None` when it cannot start on them at all.
    fn stretch(&self, spare: u32, width: u32) -> Option<u32> {
        let starts = self.fixed && self.least <= spare;
        starts.then(|| self.ceiling.min(width).div_ceil(spare))
    }
}

/// Picks the ready leaves that start now and the width each one gets.
///
/// `width` is the lease's whole width and `active` holds the widths of the leaves already
/// running. Each ready leaf, in order, first takes its minimum while the spare width holds it;
/// after a miss only jobs that end before more threads come free may pass. Spare width fills the
/// chosen leaves up to their maximums. Command peers divide the spare threads evenly. Without
/// `parallel`, at most one leaf runs at a time.
///
/// The optional measured CPU share funds a service client while jobs compete.
/// Its database still owns its own server slot. Give any unclaimed threads
/// back to clients, so a lone job can still use its full ceiling.
///
/// A leaf whose width cannot grow once it starts takes half of what it can use as its minimum. It
/// starts on fewer only when it ends on them before more could come free, because then nothing is
/// won by waiting.
///
/// `ends_first` says whether a leaf ends before any thread that is in use comes free, when it takes
/// that many times its usual time. It also sees one leaf chosen in this walk: the shortest for a
/// start on fewer threads, else the first.
pub fn split<'a, Id>(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: impl IntoIterator<Item = Ready<'a, Id>>,
    ends_first: impl Fn(&Id, Option<&Id>, u32) -> bool,
) -> BTreeMap<Id, u32>
where
    Id: Ord + Clone + 'a,
{
    if !parallel && !active.is_empty() {
        return BTreeMap::new();
    }
    let spare = width.saturating_sub(active.iter().sum());
    let mut ready = ready.into_iter();
    let mut seen = Vec::new();
    let (chosen, left) = walk(width, spare, parallel, &mut ready, &mut seen, &ends_first);
    fill(&seen, chosen, left)
}

/// A leaf that the walk chose, by its place in `seen`, and the threads it takes at least.
type Chosen = (usize, u32);

/// The leaves the walk chooses, by their place in `seen`, and the width they leave spare. Leaves
/// come from `ready` only as the walk first reaches them, so a later walk reads none again.
fn walk<'a, Id>(
    width: u32,
    mut spare: u32,
    parallel: bool,
    ready: &mut impl Iterator<Item = Ready<'a, Id>>,
    seen: &mut Vec<Leaf<Id>>,
    ends_first: &impl Fn(&Id, Option<&Id>, u32) -> bool,
) -> (Vec<Chosen>, u32)
where
    Id: 'a,
{
    let mut chosen = Vec::<Chosen>::new();
    let mut blocked = false;
    for at in 0.. {
        if spare == 0 {
            break;
        }
        if at == seen.len() {
            let Some(leaf) = ready.next() else {
                break;
            };
            seen.push(leaf.into());
        }
        let leaf = &seen[at];
        let ends = |beside: Option<&Chosen>, times| {
            let beside = beside.map(|&(index, _)| &seen[index].id);
            ends_first(&leaf.id, beside, times)
        };
        let mut min = leaf.least(width);
        if min > spare {
            // Leaves come longest first, so the last one chosen frees its threads first.
            let narrow = leaf.stretch(spare, width);
            if !narrow.is_some_and(|times| ends(chosen.last(), times)) {
                blocked = true;
                continue;
            }
            min = spare;
        } else if blocked && !ends(chosen.first(), 1) {
            continue;
        }
        spare -= min;
        chosen.push((at, min));
        if !parallel {
            break;
        }
    }
    (chosen, spare)
}

/// Give narrow commands their share first so any surplus goes to the wider
/// commands. Other runners keep their existing build and test funding order.
fn fill<Id: Ord + Clone>(
    seen: &[Leaf<Id>],
    mut chosen: Vec<Chosen>,
    mut spare: u32,
) -> BTreeMap<Id, u32> {
    let mut widths = BTreeMap::new();
    let share = spare > 0 && chosen.len() > 1 && chosen.iter().all(|(at, _)| seen[*at].command);
    if share {
        chosen.sort_unstable_by_key(|(at, _)| (seen[*at].max, *at));
    }
    let mut left = chosen.len() as u32;
    for &(at, min) in &chosen {
        let leaf = &seen[at];
        let offered = if share { spare.div_ceil(left) } else { spare };
        let extra = offered.min(leaf.max.saturating_sub(min));
        spare -= extra;
        left -= 1;
        widths.insert(leaf.id.clone(), min + extra);
    }
    for (at, _) in chosen {
        if spare == 0 {
            break;
        }
        let leaf = &seen[at];
        if leaf.max < leaf.ceiling {
            let funded = widths.get_mut(&leaf.id).expect("chosen leaf");
            let extra = spare.min(leaf.ceiling - *funded);
            *funded += extra;
            spare -= extra;
        }
    }
    widths
}

/// How many test processes a runner starts at once: all of its grant, or one when its tests may not
/// run side by side.
pub fn test_width(parallel: bool, granted: u32) -> u32 {
    if parallel { granted.max(1) } else { 1 }
}

#[cfg(test)]
mod tests;
