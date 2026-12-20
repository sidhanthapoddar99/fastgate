//! Where one walk spends its time, summed per phase and recorded once per walk.

use std::time::{Duration, Instant};

/// A part of a walk. `List` also holds `KeepEntry`, and both also run inside `ExplicitReads`
/// and `NodeAbove`, which list folders of their own.
#[derive(Clone, Copy)]
pub(in crate::files::ignored) enum Phase {
    Proofs,
    Loose,
    List,
    KeepEntry,
    Children,
    NodePackages,
    Python,
    EmptyFolders,
    ExplicitReads,
    NodeAbove,
    LinkedFolders,
}

const NAMES: [&str; 11] = [
    "cache_ignored_walk_proofs",
    "cache_ignored_walk_loose",
    "cache_ignored_walk_list",
    "cache_ignored_walk_keep_entry",
    "cache_ignored_walk_children",
    "cache_ignored_walk_node_packages",
    "cache_ignored_walk_python",
    "cache_ignored_walk_empty_folders",
    "cache_ignored_walk_explicit_reads",
    "cache_ignored_walk_node_above",
    "cache_ignored_walk_linked_folders",
];

#[derive(Default)]
pub(in crate::files::ignored) struct Phases {
    spent: [Duration; NAMES.len()],
}

impl Phases {
    /// Adds the time since `start` to `phase`.
    pub(in crate::files::ignored) fn since(&mut self, phase: Phase, start: Instant) {
        self.spent[phase as usize] += start.elapsed();
    }

    /// Records every phase of the walk that ran over `span`, one call each, even an empty one, so
    /// each phase's calls count the walks.
    pub(in crate::files::ignored) fn record(&self, span: (u64, u64)) {
        for (name, spent) in NAMES.iter().zip(self.spent) {
            let micros = u64::try_from(spent.as_micros()).unwrap_or(u64::MAX);
            fastgate_base::trace::agg_total(name, span, micros);
        }
    }
}
