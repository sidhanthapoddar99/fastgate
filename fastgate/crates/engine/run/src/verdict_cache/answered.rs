//! What a run settles from its stored passes before it asks the queue for anything.
//!
//! A pass settled here speaks for the moment of this look: its inputs were read twice then, and
//! nothing reads them again for this run. A target that is not settled, also one drawn for a
//! verification sample, is decided again by the process that holds the run's grant.

use super::Run;
use crate::session::ReusedPass;
use fastgate_cache::ordinary::VerdictNote;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The settled targets of one run, and those that must run although a pass matches.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answered {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub passes: BTreeMap<String, Answer>,
    /// The targets drawn for a verification sample: each runs fresh, however often it is decided.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sampled: BTreeSet<String>,
}

/// One settled target: its pass, the cases its runner skipped, and the note that says why.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub pass: ReusedPass,
    pub skipped: usize,
    pub note: VerdictNote,
}

impl Answered {
    pub fn is_empty(&self) -> bool {
        self.passes.is_empty() && self.sampled.is_empty()
    }

    /// Those of `targets` that no stored pass answered, in their order.
    pub fn left(&self, targets: &[String]) -> Vec<String> {
        let waits = |name: &&String| !self.passes.contains_key(*name);
        targets.iter().filter(waits).cloned().collect()
    }

    /// Keeps only as many passes as fit in `limit` bytes of JSON. Each other target waits again.
    pub fn keep_within(&mut self, limit: usize) {
        let mut used = 0;
        self.passes.retain(|name, answer| {
            let written = serde_json::to_vec(&(name, answer));
            used += written.map_or(limit, |json| json.len());
            used <= limit
        });
    }
}

impl Run<'_> {
    /// Decides each of `asked` before the run has a grant, and keeps the note of each one settled.
    pub fn answer(mut self, asked: &[(String, BTreeMap<String, String>)]) -> Answered {
        self.draw_test_samples();
        let decided = self.decide_all(asked);
        let mut notes = self.keep_reused();
        let passes = decided.reused.into_iter().filter_map(|(name, found)| {
            let (pass, skipped) = found;
            let note = notes.remove(&name)?;
            Some((
                name,
                Answer {
                    pass,
                    skipped,
                    note,
                },
            ))
        });
        Answered {
            passes: passes.collect(),
            sampled: decided.sampled,
        }
    }

    /// Runs each of `targets` fresh when a pass matches it, because an earlier decision of this run
    /// drew it for a verification sample.
    pub fn sample(&mut self, targets: &BTreeSet<String>) {
        self.drawn.clone_from(targets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_cache::ordinary::VerdictState;

    fn answered(names: &[String]) -> Answered {
        let answer = Answer {
            pass: ReusedPass {
                origin: "run-1".into(),
                passed: 3,
            },
            skipped: 1,
            note: VerdictNote {
                state: VerdictState::Reused,
                why: "it matches".into(),
                changed: Vec::new(),
                changed_environment: Default::default(),
                origin: Some("run-1".into()),
                unwatched: Vec::new(),
            },
        };
        Answered {
            passes: names.iter().map(|n| (n.clone(), answer.clone())).collect(),
            sampled: BTreeSet::new(),
        }
    }

    #[test]
    fn passes_that_do_not_fit_leave_their_targets_to_the_worker() {
        let names: Vec<String> = ["a", "b", "c"].map(str::to_owned).into();
        let whole = answered(&names);
        assert_eq!(whole.left(&names), [""; 0]);
        let written = serde_json::to_string(&whole).unwrap();
        let mut read: Answered = serde_json::from_str(&written).unwrap();
        read.keep_within(written.len());
        assert_eq!(read.passes["b"].pass.passed, 3);
        assert_eq!(read.left(&names), [""; 0]);
        read.keep_within(written.len() * 2 / 3);
        assert_eq!(read.left(&names), ["c"]);
        read.keep_within(0);
        assert_eq!(read.left(&names), names);
    }
}
