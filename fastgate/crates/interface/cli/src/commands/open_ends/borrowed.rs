//! A gate can lose its whole worker at the memory cap. The supervisor
//! accepts a borrower's proof only for the exact copies it retired cleanly.

use super::{Home, OpenEnds, ProjectId, keep, names, open};
use fastgate_base::RunId;
use fastgate_cache::ordinary::Results;
use fastgate_run::verdict_cache::DeferredPass;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct Waiting<T> {
    copies: BTreeSet<RunId>,
    proof: T,
}

impl OpenEnds<'_> {
    pub(in crate::commands) fn waiting(&self, copies: BTreeSet<RunId>, proof: &DeferredPass) {
        let name = format!("borrowed.{}.{}", self.lease, RunId::generate());
        if let Ok(bytes) = serde_json::to_vec(&Waiting { copies, proof }) {
            keep((self.home, self.project), &name, &bytes);
        }
    }
}

/// Consume only the notes of the worker that has just ended. A missing or
/// incomplete receipt, including a stop that reported a kill, proves nothing.
pub(in crate::commands) fn finish(
    (home, project, root): (&Home, &ProjectId, &Path),
    lease: &RunId,
    clean: Option<&BTreeSet<RunId>>,
) {
    let Some(folder) = open(home, project) else {
        return;
    };
    let store = std::cell::OnceCell::new();
    for name in names(&folder, &format!("borrowed.{lease}.")) {
        if let Some(clean) = clean
            && let Ok(Some(bytes)) = folder.read_bounded(&name, 64 << 20)
            && let Ok(note) = serde_json::from_slice::<Waiting<DeferredPass>>(&bytes)
            && note.copies.is_subset(clean)
            && let Ok(store) = store.get_or_init(|| Results::open_verdict(home, project))
        {
            note.proof.returned(store, root);
        }
        let _ = folder.remove(&name);
    }
}
