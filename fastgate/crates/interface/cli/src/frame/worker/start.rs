//! What a run's coordinator knew of a leaf before the work that the leaf's worker may use.

use fastgate_run::verdict_cache;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// One look at a leaf's inputs. A worker that uses another target's build, or the files of the
/// shared steps, stores a pass only if its inputs did not move since. A later look replaces the
/// start whole, because a digest of one look beside the time of another would let a file that
/// moved between the two go unnoticed or blame it on the wrong change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Start {
    /// The digest of the snapshot.
    snapshot: String,
    /// The stamp of each folder of a declared read, so a worker whose folders alone moved names
    /// them. `None` when the look refused the leaf a pass, so it kept none.
    folders: Option<BTreeMap<String, String>>,
    /// When the look began, as Unix `(secs, nanos)`, so a worker names the files that changed
    /// later.
    began: Option<(i64, i64)>,
    /// The content of the ignored files, for a leaf that a step without `inputs` runs before.
    /// `None` when the look came before the steps.
    ignored: Option<verdict_cache::Content>,
}

/// The start of each leaf that a look gave one, by the leaf's name.
pub(crate) type Starts = BTreeMap<String, Start>;

/// The moment before a look, from which it gives the starts of its leaves.
pub(crate) struct Look(Option<(i64, i64)>);

impl Look {
    pub(crate) fn begins() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
        Self(now.and_then(|d| Some((d.as_secs().try_into().ok()?, d.subsec_nanos().into()))))
    }

    /// The starts that this look of `verdicts` gave the leaves of `snapshots`.
    pub(crate) fn starts(
        self,
        snapshots: BTreeMap<String, String>,
        verdicts: &mut verdict_cache::Run<'_>,
    ) -> Starts {
        let mut folders = verdicts.take_start_folders();
        let start = |(leaf, snapshot): (String, String)| {
            let folders = folders.remove(&leaf);
            let start = Start {
                snapshot,
                folders,
                began: self.0,
                ignored: verdicts.told_after_steps(&leaf),
            };
            (leaf, start)
        };
        snapshots.into_iter().map(start).collect()
    }
}

impl Start {
    /// Tells `verdicts`, the decisions of a worker, from what its coordinator says `leaf` started,
    /// if it says anything. `prepared` when the coordinator has run its steps.
    pub(crate) fn tell(
        start: Option<&Self>,
        (leaf, prepared): (&str, bool),
        verdicts: &mut verdict_cache::Run<'_>,
    ) {
        let snapshot = start.map(|start| start.snapshot.clone());
        let began = start.and_then(|start| start.began);
        verdicts.set_coordinator_snapshot(leaf, snapshot, began);
        if prepared {
            verdicts.tell_after_steps(leaf, start.and_then(|start| start.ignored.clone()));
        }
        if let Some(folders) = start.and_then(|start| start.folders.clone()) {
            verdicts.set_coordinator_folders(leaf, folders);
        }
    }
}
