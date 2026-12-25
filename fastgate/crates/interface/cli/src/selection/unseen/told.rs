//! What a look at the ignored files and at the resources found, for the selections that the same
//! command makes later.
//!
//! A run changes the answers while it goes on: each pass renews the record of its target, which
//! then shows no change, and proves its resources. A later selection that only looked for itself
//! would hold fewer targets than the run it belongs to. So each one is told what the one before it
//! found, also in the processes that the command starts.

use fastgate_workspace::select::{Pattern, Reason, Unseen, Why};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The outcome of one look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    pub(super) found: Vec<Found>,
    /// The targets whose records show no change, and hold all that the config names for them of what
    /// Git ignores, also through another unit.
    pub(crate) settled: BTreeSet<String>,
    /// The targets and parts that passed with their resources as they are, when somebody asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::selection) proved: Option<BTreeSet<String>>,
    /// The Rust packages that a target was not green in, for each one whose last end tells them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::selection) packages: BTreeMap<String, BTreeSet<String>>,
}

/// A target to look up, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Found {
    pub(super) target: String,
    pub(super) path: Option<String>,
    pub(super) by: Unseen,
    pub(super) kept_by: Option<Pattern>,
}

impl Seen {
    pub(super) fn finds(&self, target: &str) -> bool {
        self.found.iter().any(|found| found.target == target)
    }

    /// Whether something that `target` counts gave a reason to look it up.
    fn moved(&self, target: &str) -> bool {
        let mut own = self.found.iter().filter(|found| found.target == target);
        own.any(|found| !matches!(found.by, Unseen::NotGreen { .. }))
    }

    /// The found targets as a selection takes them.
    pub(crate) fn reasons(&self) -> Vec<(String, Reason)> {
        let reason = |found: &Found| {
            let (by, kept_by) = (found.by, found.kept_by.clone());
            let why = Why::Unseen { by, kept_by };
            let path = found.path.clone();
            (found.target.clone(), Reason { path, why })
        };
        self.found.iter().map(reason).collect()
    }

    /// What was found first, and each target that only the `later` look found. A target that shows
    /// no change any more has passed since, and still belongs to the command. One that both looks
    /// settled is settled.
    pub(super) fn and(mut self, mut later: Self) -> Self {
        // A check that was not green can have more to look up by now.
        later.found.retain(|found| !self.moved(&found.target));
        self.found.append(&mut later.found);
        self.settled = &self.settled & &later.settled;
        self
    }
}

/// How a selection learns what changed that Git does not list.
#[derive(Clone, Copy)]
pub(crate) enum Sight<'a> {
    /// It looks for a command that only reads, such as `fastgate plan`. It reads no recorded file
    /// whose revision can speak for it, because it could not keep what it found out.
    ReadOnly,
    /// It looks for a command that runs targets. A recorded file that moved but holds the recorded
    /// content selects nothing, and the record keeps its revision now, so later looks read it no
    /// more. What an earlier selection of the command found stays.
    Save(Option<&'a Seen>),
    /// The first look of a gate. It also finds the checks that are not green here, which no other
    /// command asks for: a run of the changes goes over what they reach and no more.
    Gate,
    /// It takes what the run found and looks at nothing, because the run is under way.
    Told(&'a Seen),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(found: &[(&str, &str)], settled: &[&str]) -> Seen {
        let found = found.iter().map(|&(target, path)| Found {
            target: target.into(),
            path: Some(path.into()),
            by: Unseen::Moved,
            kept_by: None,
        });
        Seen {
            found: found.collect(),
            settled: settled.iter().map(|&name| name.into()).collect(),
            ..Seen::default()
        }
    }

    #[test]
    fn a_later_look_adds_targets_and_takes_none_away() {
        let first = seen(&[("a", "one")], &["b", "c"]);
        let passed = seen(&[], &["a", "b", "c"]);
        assert_eq!(first.clone().and(passed), first);
        let edited = seen(&[("a", "two"), ("b", "two")], &["c"]);
        let both = seen(&[("a", "one"), ("b", "two")], &["c"]);
        assert_eq!(first.and(edited), both, "`b` is settled no more");
    }

    #[test]
    fn a_worker_reads_what_its_starter_wrote() {
        let mut told = seen(&[("a", "one")], &["b"]);
        told.proved = Some(["c".into()].into());
        told.found[0].kept_by = Some(Pattern::in_file("!one".into(), "top/.fastignore".as_ref()));
        let text = serde_json::to_vec(&told).expect("written");
        assert_eq!(serde_json::from_slice::<Seen>(&text).expect("read"), told);
    }
}
