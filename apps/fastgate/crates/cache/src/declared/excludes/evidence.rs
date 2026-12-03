use super::{StoreRevision, refusal};
use crate::Unkeyable;
use fastgate_observe::ordinary::InputStamp;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Default)]
pub(in crate::declared) struct PrunedInputs {
    pub metadata: BTreeSet<PathBuf>,
    pub interpreters: BTreeSet<PathBuf>,
    pub link_stamps: BTreeMap<PathBuf, InputStamp>,
    pub revisions: BTreeMap<PathBuf, StoreRevision>,
}

impl PrunedInputs {
    pub(in crate::declared) fn merge(&mut self, other: Self) -> Result<(), Unkeyable> {
        self.metadata.extend(other.metadata);
        self.interpreters.extend(other.interpreters);
        merge_evidence(&mut self.link_stamps, other.link_stamps)?;
        merge_evidence(&mut self.revisions, other.revisions)
    }
}

pub(super) fn merge_evidence<T: Eq>(
    into: &mut BTreeMap<PathBuf, T>,
    incoming: BTreeMap<PathBuf, T>,
) -> Result<(), Unkeyable> {
    for (path, value) in incoming {
        if into.get(&path).is_some_and(|before| *before != value) {
            return Err(refusal(
                "dependency store evidence changed during collection",
            ));
        }
        into.insert(path, value);
    }
    Ok(())
}
