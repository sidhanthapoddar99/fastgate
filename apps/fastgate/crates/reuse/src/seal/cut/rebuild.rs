//! Record only producer-owned questions that may be resolved by a fresh build.

use super::{CutTarget, CutTargetDraft};
use fastgate_segment::Error;
use std::{collections::BTreeSet, ops::Range};

const INCOMPLETE: Error = Error::Malformed("a rebuild needs the complete common producer fold");
const FOREIGN: Error = Error::Malformed("a rebuild posting is also used by a case");

pub(super) fn ordinals(draft: &CutTargetDraft) -> Result<Vec<u32>, Error> {
    let Some(first) = draft.rebuild.first() else {
        return Ok(Vec::new());
    };
    let producer = first.unit;
    let common = draft.common.iter().copied().collect::<BTreeSet<_>>();
    if common.len() != draft.common.len() || common.iter().any(|label| label.unit != producer) {
        return Err(INCOMPLETE);
    }
    let rebuild = draft.rebuild.iter().copied().collect::<BTreeSet<_>>();
    if rebuild.len() != draft.rebuild.len() || !rebuild.is_subset(&common) {
        return Err(INCOMPLETE);
    }
    if draft.cases.iter().any(|case| {
        (case.pass.is_some() && case.class == producer)
            || case.asked.iter().any(|label| rebuild.contains(label))
    }) {
        return Err(FOREIGN);
    }
    Ok(rebuild.into_iter().map(|label| label.ordinal).collect())
}

pub(super) fn require_complete(
    common: impl IntoIterator<Item = u32>,
    span: Range<u32>,
) -> Result<(), Error> {
    if common.into_iter().eq(span) {
        Ok(())
    } else {
        Err(INCOMPLETE)
    }
}

pub(super) struct Postings<'a> {
    first: u32,
    ordinals: &'a [[u8; 4]],
}

impl<'a> Postings<'a> {
    pub(super) fn read(target: &CutTarget<'a>, saved: &'a [u8]) -> Result<Option<Self>, Error> {
        if saved.is_empty() {
            return Ok(None);
        }
        let first = target.common_labels().next().ok_or(INCOMPLETE)?;
        let (span, _, _, row) = target.owner(first).ok_or(INCOMPLETE)?;
        require_complete(target.common_labels(), span.clone())?;
        let ordinals = read_ordinals(saved, span.end - span.start)?;
        if (0..target.index().cases()).any(|pos| {
            target.index().pass(pos).is_some() && target.index().class(pos) == Some(*row)
        }) {
            return Err(FOREIGN);
        }
        Ok(Some(Self {
            first: span.start,
            ordinals,
        }))
    }

    pub(super) fn contains(&self, global: u32) -> bool {
        global.checked_sub(self.first).is_some_and(|ordinal| {
            self.ordinals
                .binary_search_by_key(&ordinal, |bytes| u32::from_le_bytes(*bytes))
                .is_ok()
        })
    }
}

fn read_ordinals(saved: &[u8], labels: u32) -> Result<&[[u8; 4]], Error> {
    let (ordinals, rest) = saved.as_chunks::<4>();
    if !rest.is_empty()
        || ordinals
            .windows(2)
            .any(|pair| u32::from_le_bytes(pair[0]) >= u32::from_le_bytes(pair[1]))
        || ordinals
            .last()
            .is_some_and(|last| u32::from_le_bytes(*last) >= labels)
    {
        return Err(Error::Malformed("invalid rebuild label ordinals"));
    }
    Ok(ordinals)
}
