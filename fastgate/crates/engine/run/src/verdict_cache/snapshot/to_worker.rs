//! What a worker gets of the look that its coordinator took at a target.

use super::{Facts, Snapshot, until};
use crate::language::TestsFrom;
use fastgate_cache::declared::{Place, RunInputs, RunInputsHandoff};
use fastgate_cache::files::Files;
use fastgate_cache::outputs::{Outputs, OutputsHandoff};
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path, sync::Arc};

/// A [`Snapshot`] but for its look at the checkout, which all targets of one file share. A field
/// that is missing is an error, an `Option` too.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::verdict_cache) struct SnapshotHandoff {
    looked: (i64, i64),
    #[serde(deserialize_with = "Option::deserialize")]
    warning: Option<String>,
    computed: BTreeSet<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    wrapped: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    test_files: Option<Vec<String>>,
    leads_back: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    tests_from: Option<TestsFrom>,
    pub(in crate::verdict_cache) inputs: RunInputsHandoff,
    facts: Facts,
    outputs: OutputsHandoff,
}

impl Snapshot {
    /// This look for the worker of `target`, or `None` when the worker must look for itself. Each
    /// field is named, so a new one does not compile until someone says whether a worker needs it.
    pub(in crate::verdict_cache) fn to_handoff(
        &self,
        target: &str,
        max_bytes: usize,
    ) -> Option<SnapshotHandoff> {
        let Self {
            looked,
            warning,
            computed,
            wrapped,
            test_files,
            leads_back,
            tests_from,
            files,
            inputs,
            facts,
            outputs,
            // The target's note, which goes with it, ends with these words.
            data_note: _,
            // The coordinator is done with these: it has decided, made the build folders, and tells
            // each worker behind a step where the others build.
            draft: _,
            unbuilt: _,
            builds: _,
            // Each is a hash of the fields above.
            digest: _,
            toolchain: _,
            // Steps run before this target, and its worker looks after them.
            unsaid: None,
        } = self
        else {
            return None;
        };
        Some(SnapshotHandoff {
            looked: *looked,
            warning: warning.clone(),
            computed: computed.clone(),
            wrapped: wrapped.clone(),
            test_files: test_files.clone(),
            leads_back: *leads_back,
            tests_from: *tests_from,
            inputs: inputs.to_handoff(files, target, max_bytes)?,
            facts: facts.clone(),
            outputs: outputs.to_handoff(),
        })
    }

    /// The look that `handoff` was made of, over the checkout's `files`, and `wide` for a target
    /// that counts the whole checkout.
    pub(in crate::verdict_cache) fn from_handoff(
        handoff: SnapshotHandoff,
        (files, wide): (&Arc<Files>, Option<&Arc<Files>>),
        target: &str,
        place: &Place<'_>,
        loaded: &Loaded,
    ) -> Option<Self> {
        let SnapshotHandoff {
            looked,
            warning,
            computed,
            wrapped,
            test_files,
            leads_back,
            tests_from,
            inputs,
            facts,
            outputs,
        } = handoff;
        let project = &loaded.project;
        let inputs = RunInputs::from_handoff(inputs, files, wide, target, place, project, until())?;
        let prefix = Path::new(&place.repo.prefix);
        let (top, root) = (files.root(), &loaded.root);
        let outputs = Outputs::from_handoff(outputs, top, prefix, &place.exclude, root)?;
        Some(Self {
            looked,
            computed,
            wrapped,
            test_files,
            leads_back,
            tests_from,
            ..Self::new(warning, Arc::clone(files), inputs, facts, outputs)
        })
    }
}
