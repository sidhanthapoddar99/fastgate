//! How a lease's threads split across the targets that are ready to start.

use fastgate_workspace::config::RunKind;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// The most threads a ready leaf can use in a parallel run. A command with
/// no width of its own keeps its one-thread default beside other targets.
pub fn leaf_width(kind: &RunKind) -> u32 {
    match kind {
        RunKind::Command { .. } => kind.command_width().unwrap_or(1),
        RunKind::Parts(_) => unreachable!("an assigned job is a leaf"),
        _ => kind.thread_cap().map_or(u32::MAX, NonZeroU32::get),
    }
}

/// One ready leaf as the walk sees it.
struct Leaf<Id> {
    id: Id,
    command: bool,
    max: u32,
    ceiling: u32,
    copies: u32,
    /// Whether its least width is half its cap when no other leaf funds its builds.
    capped: bool,
    /// Whether its width stays as it starts, so its least width is always half its cap.
    fixed: bool,
}

impl<Id> Leaf<Id> {
    /// The fewest threads the leaf starts on, within the lease: half its declared cap when its
    /// width cannot grow once it starts, half its most when it is a Rust target nobody funds, else
    /// one. Starting on `s` of `c` threads stretches the part that cannot grow by `c / s`, and the
    /// wait for more threads is unknown, so half bounds the loss at twice the time either way. A
    /// fixed leaf's half comes from its cap, not from a measured share, because its share was
    /// measured on the threads it last got: a run on one thread would hold every later one there.
    fn least(&self, alone: bool, width: u32) -> u32 {
        let half = |most: u32| most.min(width).div_ceil(2).max(1);
        let min = if self.fixed {
            half(self.ceiling)
        } else if alone {
            half(self.max)
        } else {
            1
        };
        // Wait for peers to release the full batch. If even an empty
        // lease cannot fit it, launch the worker to report the shortfall
        // after its last pass lookup and before starting any services.
        min.max(self.copies.min(self.ceiling).min(width))
    }
}

/// Picks the ready leaves that start now and the width each one gets.
///
/// `width` is the lease's whole width and `active` holds the widths of the leaves already
/// running. Each ready leaf, in order, first takes its minimum while the spare width holds it;
/// after a miss only jobs that fit the backfill window may pass. Spare width fills the chosen leaves
/// up to their maximums. Command peers divide the spare threads evenly. Without `parallel`, at most one leaf runs at a time.
///
/// The optional measured CPU share funds a service client while jobs compete.
/// Its database still owns its own server slot. Give any unclaimed threads
/// back to clients, so a lone job can still use its full ceiling.
///
/// The backfill predicate sees the candidate and the first job chosen in this walk.
/// A capped leaf whose width cannot grow once it starts takes half its cap as its minimum. A capped
/// Rust target builds on its own width, so it starts at one thread only when `pooled` says another
/// leaf funds its builds: one of the other leaves chosen with it, or one that already runs.
/// Otherwise half its cap is its minimum, and the walk runs again without it at one thread.
pub fn split<'a, Id>(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: impl IntoIterator<Item = (Id, &'a RunKind, Option<NonZeroU32>, u32)>,
    pooled: impl Fn(&Id, &[&Id]) -> bool,
    backfill: impl Fn(&Id, Option<&Id>) -> bool,
) -> BTreeMap<Id, u32>
where
    Id: Ord + Clone,
{
    if !parallel && !active.is_empty() {
        return BTreeMap::new();
    }
    let spare = width.saturating_sub(active.iter().sum());
    let mut ready = ready.into_iter();
    let mut seen = Vec::new();
    let mut alone = std::collections::BTreeSet::new();
    loop {
        let (chosen, left) = walk(
            width, spare, parallel, &mut ready, &mut seen, &alone, &backfill,
        );
        let lonely: Vec<usize> = chosen
            .iter()
            .copied()
            .filter(|at| seen[*at].capped && !alone.contains(at))
            .filter(|at| {
                let others: Vec<&Id> = chosen
                    .iter()
                    .filter(|other| *other != at)
                    .map(|other| &seen[*other].id)
                    .collect();
                !pooled(&seen[*at].id, &others)
            })
            .collect();
        if lonely.is_empty() {
            return fill(&seen, chosen, &alone, width, left);
        }
        // Each pass raises one more leaf's minimum, so the walk ends.
        alone.extend(lonely);
    }
}

/// The leaves the walk chooses, by their place in `seen`, and the width they leave spare. Leaves
/// come from `ready` only as the walk first reaches them, so a later walk reads none again.
fn walk<'a, Id>(
    width: u32,
    mut spare: u32,
    parallel: bool,
    ready: &mut impl Iterator<Item = (Id, &'a RunKind, Option<NonZeroU32>, u32)>,
    seen: &mut Vec<Leaf<Id>>,
    alone: &std::collections::BTreeSet<usize>,
    backfill: &impl Fn(&Id, Option<&Id>) -> bool,
) -> (Vec<usize>, u32) {
    let mut chosen = Vec::<usize>::new();
    let mut blocked = false;
    for at in 0.. {
        if spare == 0 {
            break;
        }
        if at == seen.len() {
            let Some(leaf) = ready.next() else {
                break;
            };
            let (id, kind, share, copies) = leaf;
            let ceiling = leaf_width(kind);
            seen.push(Leaf {
                id,
                max: share.map_or(ceiling, |cores| ceiling.min(cores.get())),
                ceiling,
                copies,
                capped: kind.starts_at_cap(),
                fixed: kind.fixed_by_cap(),
                command: matches!(kind, RunKind::Command { .. } | RunKind::PerFile(_)),
            });
        }
        let leaf = &seen[at];
        let min = leaf.least(alone.contains(&at), width);
        if min > spare {
            blocked = true;
            continue;
        }
        if blocked && !backfill(&leaf.id, chosen.first().map(|&index| &seen[index].id)) {
            continue;
        }
        spare -= min;
        chosen.push(at);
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
    mut chosen: Vec<usize>,
    alone: &std::collections::BTreeSet<usize>,
    width: u32,
    mut spare: u32,
) -> BTreeMap<Id, u32> {
    let mut widths = BTreeMap::new();
    let share = spare > 0 && chosen.len() > 1 && chosen.iter().all(|at| seen[*at].command);
    if share {
        chosen.sort_unstable_by_key(|at| (seen[*at].max, *at));
    }
    let mut left = chosen.len() as u32;
    for &at in &chosen {
        let leaf = &seen[at];
        let min = leaf.least(alone.contains(&at), width);
        let offered = if share { spare.div_ceil(left) } else { spare };
        let extra = offered.min(leaf.max.saturating_sub(min));
        spare -= extra;
        left -= 1;
        widths.insert(leaf.id.clone(), min + extra);
    }
    for at in chosen {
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

/// How many test processes a runner starts at once: its grant, within its declared cap, and at
/// least one.
pub fn test_width(cap: Option<std::num::NonZeroU32>, granted: u32) -> u32 {
    cap.map_or(granted, |threads| granted.min(threads.get()))
        .max(1)
}

#[cfg(test)]
mod tests;
