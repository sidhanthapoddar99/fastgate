//! How a lease's threads split across the targets that are ready to start.

use fastgate_workspace::config::RunKind;
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// A ready target's smallest width is more than the whole lease holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooWide {
    pub target: String,
    pub min: u32,
    pub width: u32,
}

impl std::fmt::Display for TooWide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "target `{}` needs {} threads but the enclosing lease holds {}",
            self.target, self.min, self.width
        )
    }
}

/// A leaf's smallest and largest thread width. A command with a declared width takes exactly
/// that; any other leaf starts at one and may grow to its declared cap, or without limit. A Rust
/// target's cap bounds its test processes, and [`split`] raises its least width to the cap when no
/// other leaf funds its builds.
pub fn leaf_width(kind: &RunKind) -> (u32, u32) {
    if let Some(width) = kind.command_width() {
        return (width, width);
    }
    match kind {
        RunKind::Command { .. } => (1, 1),
        RunKind::Parts(_) => unreachable!("an assigned job is a leaf"),
        _ => (1, kind.thread_cap().map_or(u32::MAX, NonZeroU32::get)),
    }
}

/// One ready leaf as the walk sees it.
struct Leaf<Id> {
    id: Id,
    min: u32,
    max: u32,
    /// Whether its least width is its cap when no other leaf funds its builds.
    capped: bool,
}

/// Picks the ready leaves that start now and the width each one gets.
///
/// `width` is the lease's whole width and `active` holds the widths of the leaves already
/// running. Each ready leaf, in order, first takes its minimum while the spare width holds it;
/// after a miss only jobs that fit the backfill window may pass. Spare width fills the chosen leaves
/// up to their maximums, in the same order. Without `parallel`, at most one leaf runs at a time.
///
/// The backfill predicate sees the candidate and the first job chosen in this walk.
/// A capped Rust target builds on its own width, so it starts at one thread only when `pooled`
/// says another leaf funds its builds: one of the other leaves chosen with it, or one that already
/// runs. Otherwise its cap is its minimum, and the walk runs again without it at one thread.
pub fn split<'a, Id, E>(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: impl IntoIterator<Item = Result<(Id, &'a str, &'a RunKind), E>>,
    pooled: impl Fn(&Id, &[&Id]) -> bool,
    backfill: impl Fn(&Id, Option<&Id>) -> bool,
) -> Result<BTreeMap<Id, u32>, E>
where
    Id: Ord + Clone,
    E: From<TooWide>,
{
    if !parallel && !active.is_empty() {
        return Ok(BTreeMap::new());
    }
    let spare = width.saturating_sub(active.iter().sum());
    let mut ready = ready.into_iter();
    let mut seen = Vec::new();
    let mut alone = std::collections::BTreeSet::new();
    loop {
        let (chosen, left) = walk(
            width, spare, parallel, &mut ready, &mut seen, &alone, &backfill,
        )?;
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
            return Ok(fill(&seen, &chosen, &alone, width, left));
        }
        // Each pass raises one more leaf's minimum, so the walk ends.
        alone.extend(lonely);
    }
}

/// The leaves the walk chooses, by their place in `seen`, and the width they leave spare. A leaf in
/// `alone` takes its cap, within the lease, as its minimum. Leaves come from `ready` only as the
/// walk first reaches them, so a later walk reads none again.
fn walk<'a, Id, E>(
    width: u32,
    mut spare: u32,
    parallel: bool,
    ready: &mut impl Iterator<Item = Result<(Id, &'a str, &'a RunKind), E>>,
    seen: &mut Vec<Leaf<Id>>,
    alone: &std::collections::BTreeSet<usize>,
    backfill: &impl Fn(&Id, Option<&Id>) -> bool,
) -> Result<(Vec<usize>, u32), E>
where
    E: From<TooWide>,
{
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
            let (id, name, kind) = leaf?;
            let (min, max) = leaf_width(kind);
            if min > width {
                return Err(TooWide {
                    target: name.into(),
                    min,
                    width,
                }
                .into());
            }
            let capped = kind.starts_at_cap();
            seen.push(Leaf {
                id,
                min,
                max,
                capped,
            });
        }
        let leaf = &seen[at];
        let min = if alone.contains(&at) {
            leaf.max.min(width)
        } else {
            leaf.min
        };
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
    Ok((chosen, spare))
}

/// The width of each chosen leaf: its minimum, then the spare width up to its maximum, in order.
fn fill<Id: Ord + Clone>(
    seen: &[Leaf<Id>],
    chosen: &[usize],
    alone: &std::collections::BTreeSet<usize>,
    width: u32,
    mut spare: u32,
) -> BTreeMap<Id, u32> {
    let mut widths = BTreeMap::new();
    for at in chosen {
        let leaf = &seen[*at];
        let min = if alone.contains(at) {
            leaf.max.min(width)
        } else {
            leaf.min
        };
        let extra = spare.min(leaf.max.saturating_sub(min));
        spare -= extra;
        widths.insert(leaf.id.clone(), min + extra);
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
