//! Complete per-fold revisions of twice-confirmed runtime questions, kept in memory only.

use super::{Candidate, Posting, live};
use crate::CutUnit;
use fastgate_tree::Digest;
use std::collections::BTreeMap;

/// The revision of every live input read by an exact authenticated class fold.
pub type RuntimeRevisions = BTreeMap<CutUnit, Digest>;

pub(super) fn collect(
    revisions: &mut RuntimeRevisions,
    candidate: &Candidate,
    units: &BTreeMap<CutUnit, Vec<Posting>>,
    inputs: &[Result<live::Observation, live::Failure>],
) {
    for (&unit, postings) in units {
        if let Some(revision) = folded_revision(candidate, postings, inputs) {
            revisions.insert(unit, revision);
        }
    }
}

fn folded_revision(
    candidate: &Candidate,
    postings: &[Posting],
    inputs: &[Result<live::Observation, live::Failure>],
) -> Option<Digest> {
    if postings.len() != candidate.questions.len() {
        return None;
    }
    let stamps = postings
        .iter()
        .enumerate()
        .map(|(ordinal, posting)| {
            if ordinal != posting.ordinal {
                return None;
            }
            let index = *candidate.questions.get(ordinal)?;
            Some(inputs.get(index)?.as_ref().ok()?.revision()?.0)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Digest::of(stamps.as_flattened()))
}
