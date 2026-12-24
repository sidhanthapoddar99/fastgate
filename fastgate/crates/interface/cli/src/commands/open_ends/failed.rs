//! Which targets of a gate failed, for as long as the gate cannot know it.
//!
//! A gate learns of a failure when its rung ends. A worker that is stopped before that takes the
//! failure with it, and a gate that runs again in its place could pass where a test had failed. So
//! the process that runs a target of a gate leaves a note in the project's log folder as soon as the
//! target failed, and the starter takes the notes once its worker is gone. The log folder's own
//! upkeep removes those of a starter that is gone too.

use super::{keep, open};
use fastgate_exec::process::owned;
use fastgate_run::driver::Event;
use fastgate_run::{Reported, TargetStatus};
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What the name of each note begins with. The notes of what still ran begin with their lease.
const FAILED: &str = "failed.";

/// A target that failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::commands) struct Failed {
    pub(in crate::commands) target: String,
    /// Its first failed case, when one failed by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::commands) case: Option<String>,
}

/// What one process of a gate's worker leaves of its failures.
pub(crate) struct Notes<'a> {
    place: (&'a Home, &'a ProjectId),
    name: String,
    left: BTreeSet<String>,
    /// Whether nothing of the gate was killed for memory yet.
    clear: Box<dyn Fn() -> bool + 'a>,
}

impl<'a> Notes<'a> {
    /// The notes of the run `run`, which works for the gate whose lease is `lease`. `clear` says
    /// whether nothing of the gate was killed for memory yet.
    pub(in crate::commands) fn of(
        place: (&'a Home, &'a ProjectId),
        (lease, run): (&str, &str),
        clear: impl Fn() -> bool + 'a,
    ) -> Self {
        Self {
            place,
            name: format!("{FAILED}{lease}.{run}"),
            left: BTreeSet::new(),
            clear: Box::new(clear),
        }
    }

    /// Leaves a note of the first failure that `event` tells of a target. Want of memory makes a
    /// case slow, so one that ran out of time says nothing before its target is judged. Nor does
    /// what fails because the run is told to stop, or after the kernel killed a program of the gate
    /// for memory: that kill is the stop, and the failure may come from it.
    pub(crate) fn see(&mut self, event: &Event<'_>) {
        let (target, case) = match event {
            Event::Case(case) if case.result.reported == Reported::Failed => {
                (case.target, Some(case.result.id.0.clone()))
            }
            Event::End(target, TargetStatus::Failed) => (*target, None),
            _ => return,
        };
        if owned::stopping() || !self.left.insert(target.to_owned()) || !(self.clear)() {
            return;
        }
        let name = format!("{}.{}", self.name, self.left.len());
        let failed = Failed {
            target: target.to_owned(),
            case,
        };
        // Without the note a lost worker's failure goes unnoticed, as in a store that cannot be
        // written.
        if let Ok(bytes) = serde_json::to_vec(&failed) {
            keep(self.place, &name, &bytes);
        }
    }
}

/// Takes what the worker of the gate whose lease is `lease` left of its failures, one for each
/// target.
pub(in crate::commands) fn take((home, project): (&Home, &ProjectId), lease: &str) -> Vec<Failed> {
    let Some(folder) = open(home, project) else {
        return Vec::new();
    };
    let mut failed = BTreeMap::new();
    for name in super::names(&folder, &format!("{FAILED}{lease}.")) {
        if let Some(note) = super::read::<Failed>(&folder, &name) {
            let known = failed
                .entry(note.target.clone())
                .or_insert_with(|| note.clone());
            known.case = known.case.take().or(note.case);
        }
        let _ = folder.remove(&name);
    }
    failed.into_values().collect()
}
