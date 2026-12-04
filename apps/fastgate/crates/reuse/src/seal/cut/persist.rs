//! Remap case and posting rows as other sealed units are inserted or replaced.

use super::{CutCaseDraft, CutLabel, CutTarget, CutTargetDraft, CutUnit, Metadata, label_owners};
use crate::seal::{codec, not_stored};
use fastgate_cut::{RecordedCase, TestsColumn};
use fastgate_diag::Result;
use fastgate_segment::{Error, Seal, SealBuilder};
use fastgate_tree::Digest;
use std::collections::{BTreeMap, BTreeSet};

/// Bounds expansion of each two-byte posting into an owned label reference on rewrite.
pub(super) const MAX_CUT_LABELS: usize = 1 << 19;

pub(crate) type TargetRows = BTreeMap<Digest, CutTargetDraft>;

pub(in super::super) fn read_targets(file: &Seal) -> Result<TargetRows> {
    let metadata = Metadata::read(file).map_err(not_stored)?;
    if file.targets() == 0 {
        return Ok(TargetRows::new());
    }
    let owners = label_owners(file)?;
    let mut remaining = MAX_CUT_LABELS;
    metadata
        .iter()
        .map(|(weak, row)| {
            let view = row.open(file, &owners)?;
            let draft = view.to_draft(&mut remaining)?;
            Ok((*weak, draft))
        })
        .collect()
}

impl CutTarget<'_> {
    /// The authenticated rows expressed as exact folds and local label ordinals.
    pub fn draft(&self) -> Result<CutTargetDraft> {
        let mut remaining = MAX_CUT_LABELS;
        self.to_draft(&mut remaining)
    }

    fn to_draft(&self, remaining: &mut usize) -> Result<CutTargetDraft> {
        let missing = |what| not_stored(format!("a test seal has no {what}"));
        let target = &self.target;
        let mut common = Vec::new();
        let mut rebuild = Vec::new();
        let mut cases = (0..self.index.cases())
            .map(|n| {
                Ok(CutCaseDraft {
                    id: self.index.id(n).ok_or_else(|| missing("case identity"))?,
                    class: self
                        .index
                        .class(n)
                        .and_then(|class| self.unit(class))
                        .ok_or_else(|| missing("case class"))?,
                    asked: Vec::new(),
                    pass: self.index.pass(n),
                    cohort: self.cohort(n).ok_or_else(|| missing("case cohort"))?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for number in 0..target.lists() {
            let (global, postings) = target.list(number).ok_or_else(|| missing("posting list"))?;
            *remaining = remaining
                .checked_sub(postings.len().max(1))
                .ok_or_else(|| not_stored("test posting lists exceed the rewrite limit"))?;
            let label = self
                .label(global)
                .ok_or_else(|| missing("posting label owner"))?;
            if postings.is_empty() {
                common.push(label);
                if self.is_rebuild(global) {
                    rebuild.push(label);
                }
            } else {
                for at in postings.iter() {
                    cases[usize::from(at)].asked.push(label);
                }
            }
        }
        Ok(CutTargetDraft {
            weak: Digest(*target.key()),
            common,
            rebuild,
            cases,
        })
    }
}

pub(in super::super) fn write_targets(
    seal: &mut SealBuilder,
    targets: &TargetRows,
    addresses: &BTreeMap<CutUnit, codec::UnitAddress>,
) -> std::result::Result<(), Error> {
    let mut remaining = MAX_CUT_LABELS;
    for draft in targets.values() {
        let mut common = translate(&draft.common, addresses, &mut remaining)?;
        if let Some(first) = draft.rebuild.first() {
            let span = unit_address(&first.unit, addresses)?.labels;
            common.sort_unstable();
            super::rebuild::require_complete(
                common.iter().copied(),
                span.first..span.first + span.count,
            )?;
        }
        let mut classes = BTreeMap::new();
        let cases = draft
            .cases
            .iter()
            .map(|case| {
                let class = case.class.class();
                let index = unit_address(&case.class, addresses)?.row;
                if classes.insert(class, index).is_some_and(|old| old != index) {
                    return Err(Error::Malformed("duplicate test class digest"));
                }
                Ok(RecordedCase {
                    id: case.id,
                    extra: class,
                    asked: translate(&case.asked, addresses, &mut remaining)?,
                    pass: case.pass,
                })
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let column = TestsColumn::build(cases, &common).map_err(cut_error)?;
        let class_units = classes.into_values().collect::<Vec<_>>();
        column
            .write(seal, draft.weak.as_bytes(), &class_units)
            .map_err(cut_error)?;
    }
    Ok(())
}

fn translate(
    labels: &[CutLabel],
    addresses: &BTreeMap<CutUnit, codec::UnitAddress>,
    remaining: &mut usize,
) -> std::result::Result<Vec<u32>, Error> {
    *remaining = remaining
        .checked_sub(labels.len())
        .ok_or(Error::Limit("too many test postings"))?;
    labels
        .iter()
        .map(|label| {
            let owner = unit_address(&label.unit, addresses)?;
            (label.ordinal < owner.labels.count)
                .then(|| owner.labels.first + label.ordinal)
                .ok_or(Error::Malformed(
                    "a test posting names a label outside its unit",
                ))
        })
        .collect()
}

pub(in super::super) fn units(targets: &TargetRows) -> BTreeSet<CutUnit> {
    targets.values().flat_map(CutTargetDraft::units).collect()
}

fn unit_address<'a>(
    unit: &CutUnit,
    addresses: &'a BTreeMap<CutUnit, codec::UnitAddress>,
) -> std::result::Result<&'a codec::UnitAddress, Error> {
    addresses
        .get(unit)
        .ok_or(Error::Malformed("a test column names an uncredited fold"))
}

fn cut_error(error: fastgate_cut::Error) -> Error {
    use fastgate_cut::Error as CutError;
    match error {
        CutError::Invalid(why) | CutError::Malformed(why) => Error::Malformed(why),
        CutError::Limit(why) => Error::Limit(why),
        CutError::Seal(error) => error,
    }
}
