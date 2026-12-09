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
/// that; any other leaf starts at one and may grow to its declared cap, or without limit.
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

/// Picks the ready leaves that start now and the width each one gets.
///
/// `width` is the lease's whole width and `active` holds the widths of the leaves already
/// running. Each ready leaf, in order, first takes its minimum while the spare width holds it;
/// the first one that does not fit stops the walk. Then the spare width fills the chosen leaves
/// up to their maximums, in the same order. Without `parallel`, at most one leaf runs at a time.
pub fn split<'a, Id, E>(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: impl IntoIterator<Item = Result<(Id, &'a str, &'a RunKind), E>>,
) -> Result<BTreeMap<Id, u32>, E>
where
    Id: Ord + Clone,
    E: From<TooWide>,
{
    if !parallel && !active.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut spare = width.saturating_sub(active.iter().sum());
    let mut widths = BTreeMap::new();
    let mut limits = Vec::new();
    for leaf in ready {
        let (id, name, kind) = leaf?;
        let (min, max) = leaf_width(kind);
        let min = if kind.starts_at_cap() {
            max.min(width)
        } else {
            min
        };
        if min > width {
            return Err(TooWide {
                target: name.into(),
                min,
                width,
            }
            .into());
        }
        if min > spare {
            break;
        }
        spare -= min;
        widths.insert(id.clone(), min);
        limits.push((id, max));
        if !parallel {
            break;
        }
    }
    for (id, max) in limits {
        let width = widths.get_mut(&id).expect("a selected width");
        let extra = spare.min(max.saturating_sub(*width));
        *width += extra;
        spare -= extra;
    }
    Ok(widths)
}

/// How many test processes a runner starts at once: its grant, within its declared cap, and at
/// least one.
pub fn test_width(cap: Option<std::num::NonZeroU32>, granted: u32) -> u32 {
    cap.map_or(granted, |threads| granted.min(threads.get()))
        .max(1)
}

#[cfg(test)]
mod tests;
