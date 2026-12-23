//! What a command's first look at the ignored files and at the resources found, for the processes
//! that it starts.
//!
//! A run changes the answers while it goes on: each pass renews the record of its target, which
//! then shows no change, and proves its resources. A process that starts later and looks for itself
//! would select fewer targets than the run it belongs to. So each process is told what the one
//! before it found.

use fastgate_workspace::select::{Pattern, Reason, Unseen, Why};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock, PoisonError};

/// The outcome of one look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    pub(super) found: Vec<Found>,
    /// The targets whose records show no change.
    pub(crate) settled: BTreeSet<String>,
    /// The targets and parts that passed with their resources as they are, when somebody asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) proved: Option<BTreeSet<String>>,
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
    /// no change any more has passed since, and still belongs to the command.
    pub(super) fn and(mut self, mut later: Self) -> Self {
        later.found.retain(|found| !self.finds(&found.target));
        self.found.append(&mut later.found);
        self
    }
}

/// What the process that started this one found.
#[derive(Debug, Clone)]
struct Told {
    seen: Seen,
    /// Whether this process looks too, because the command may have waited since the first look.
    looks: bool,
}

static TOLD: OnceLock<Told> = OnceLock::new();
static LAST: Mutex<Option<Seen>> = Mutex::new(None);

/// Keeps what this process was told when it started.
pub(crate) fn keep(seen: Seen, looks: bool) {
    let _ = TOLD.set(Told { seen, looks });
}

/// What a process that this one starts is told, when a look was made.
pub(crate) fn last() -> Option<Seen> {
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    last.clone()
        .or_else(|| TOLD.get().map(|told| told.seen.clone()))
}

/// The outcome of `look` together with what this process was told.
pub(super) fn with(look: impl FnOnce() -> Seen) -> Seen {
    let seen = match TOLD.get().cloned() {
        Some(told) if !told.looks => return told.seen,
        Some(told) => told.seen.and(look()),
        None => look(),
    };
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let proved = last.take().and_then(|last| last.proved);
    *last = Some(Seen {
        proved: proved.or_else(|| seen.proved.clone()),
        ..seen.clone()
    });
    seen
}

/// The targets and parts that `look` finds proven, and that were so when the command began.
pub(in crate::selection) fn proved(look: impl FnOnce() -> BTreeSet<String>) -> BTreeSet<String> {
    let told = TOLD.get();
    let first = told.and_then(|told| Some((told.seen.proved.as_ref()?, told.looks)));
    let proved = match first {
        Some((first, false)) => return first.clone(),
        Some((first, true)) => first & &look(),
        None => look(),
    };
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    last.get_or_insert_default().proved = Some(proved.clone());
    proved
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
            proved: None,
        }
    }

    #[test]
    fn a_later_look_adds_targets_and_takes_none_away() {
        let first = seen(&[("a", "one")], &["b", "c"]);
        let passed = seen(&[], &["a", "b", "c"]);
        assert_eq!(first.clone().and(passed), first);
        let edited = seen(&[("a", "two"), ("b", "two")], &["c"]);
        let both = seen(&[("a", "one"), ("b", "two")], &["b", "c"]);
        assert_eq!(first.and(edited), both);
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
