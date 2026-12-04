//! The last credited fold per recipe in one checkout. The store authenticates it, and a reader
//! still has to rebuild live answers and look up the pass under the current marks.

mod codec;
mod cut;
#[cfg(test)]
mod tests;

use crate::attempt::not_stored;
use fastgate_answer::{MEMO_ENTRY_LEN, Memo, Moment, Stamp};
use fastgate_passes::{Checkout, SealRead, Store};
use fastgate_segment::Seal;
use fastgate_tree::{Digest, Fold, PassRecord, Projection, Shape};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct SealState {
    file: Option<Box<Seal>>,
    rows: BTreeMap<Digest, codec::Index>,
}

pub(crate) use codec::SealedView;
pub(crate) use cut::TargetRows;
pub use cut::{CutCaseDraft, CutLabel, CutSeal, CutTarget, CutTargetDraft, CutUnit};

#[derive(Clone)]
pub(crate) struct SealedUnit {
    pub(crate) shape: Digest,
    pub(crate) projection: Projection,
    pub(crate) labels: Vec<Option<SealedLabel>>,
    pub(crate) nodes: Vec<Option<Digest>>,
    weak: Digest,
    answers: Digest,
    key: Digest,
    names: Vec<Vec<u8>>,
}

#[derive(Clone)]
pub(crate) struct SealedLabel {
    pub(crate) own: Digest,
    pub(crate) walks: bool,
    pub(crate) stamp: Option<Stamp>,
    pub(crate) memo: Option<[u8; MEMO_ENTRY_LEN]>,
}

impl SealState {
    pub(crate) fn read(store: &Store, checkout: &Checkout) -> fastgate_diag::Result<Self> {
        Ok(match store.read_seal(checkout)? {
            SealRead::Found(file) => Self::from_file(file),
            SealRead::Absent | SealRead::Unusable(_) => Self::default(),
        })
    }

    fn from_file(file: Box<Seal>) -> Self {
        match codec::index(&file) {
            Some(rows) => Self {
                file: Some(file),
                rows,
            },
            None => Self::default(),
        }
    }

    pub(crate) fn get(&self, weak: &Digest) -> Option<SealedView<'_>> {
        Some(self.rows.get(weak)?.view(self.file.as_deref()?))
    }

    pub(crate) fn memo(&self, recipes: &[Digest]) -> Memo {
        let mut memo = Memo::new();
        if let Ok(before) = Moment::now() {
            for view in recipes.iter().filter_map(|recipe| self.get(recipe)) {
                view.restore_memo(&mut memo, &before);
            }
        }
        memo
    }

    fn units(&self) -> BTreeMap<Digest, SealedUnit> {
        self.file.as_deref().map_or_else(BTreeMap::new, |file| {
            self.rows
                .iter()
                .filter_map(|(&weak, row)| Some((weak, row.view(file).to_owned(weak)?)))
                .collect()
        })
    }
}

impl SealedUnit {
    fn identity(&self) -> CutUnit {
        CutUnit {
            weak: self.weak,
            shape: self.shape,
            key: self.key,
        }
    }

    /// Saves the digests from one completed fold. Stamps are in the shape's label order.
    pub(crate) fn capture(
        record: &PassRecord,
        shape: &Shape,
        fold: &Fold<'_>,
        stamps: impl IntoIterator<Item = Option<Stamp>>,
        memo: &Memo,
    ) -> Option<Self> {
        let stamps: Vec<_> = stamps.into_iter().collect();
        if stamps.len() != shape.label_count() || stamps.is_empty() {
            return None;
        }
        let labels = shape.labels().zip(stamps).map(|(id, stamp)| {
            let (own, walks) = fold.label_digest(id)?;
            let memo = stamp
                .as_ref()
                .and_then(|stamp| memo.get(stamp))
                .map(|entry| entry.encode());
            Some(SealedLabel {
                own,
                walks,
                stamp,
                memo,
            })
        });
        Some(Self {
            shape: shape.digest(),
            projection: fold.projection(),
            labels: labels.collect(),
            nodes: shape.nodes().map(|id| fold.node_digest(id)).collect(),
            weak: record.weak,
            answers: record.answers,
            key: record.key,
            names: shape
                .labels()
                .map(|id| label_bytes(&shape.label(id)))
                .collect(),
        })
    }
}

fn label_bytes(label: &fastgate_tree::Label) -> Vec<u8> {
    let mut name = label.root().class().into_bytes();
    for step in label.names() {
        name.push(b'/');
        name.extend_from_slice(step.as_bytes());
    }
    name
}

/// Updates the checkout seal once after a writer has settled. The caller holds the checkout lock
/// across the read and replacement, so other recipes' rows survive the update.
pub(crate) fn write(
    store: &Store,
    checkout: &Checkout,
    units: impl IntoIterator<Item = SealedUnit>,
    updates: TargetRows,
) -> fastgate_diag::Result<()> {
    let mut units = units.into_iter().peekable();
    if units.peek().is_none() && updates.is_empty() {
        return Ok(());
    }
    let previous = SealState::read(store, checkout)?;
    let (ordinary, support, targets) = merge(&previous, units, updates)?;
    let seal = codec::encode(checkout, ordinary, support, &targets).map_err(not_stored)?;
    store.write_seal(checkout, seal)
}

type Contents = (
    BTreeMap<Digest, SealedUnit>,
    BTreeMap<CutUnit, SealedUnit>,
    TargetRows,
);

fn merge(
    previous: &SealState,
    units: impl IntoIterator<Item = SealedUnit>,
    updates: TargetRows,
) -> fastgate_diag::Result<Contents> {
    let mut targets = previous
        .file
        .as_deref()
        .map(cut::read_targets)
        .transpose()?
        .unwrap_or_default();
    targets.extend(updates);
    let mut required = cut::units(&targets);
    let mut ordinary = previous.units();
    let mut support = BTreeMap::new();
    for unit in units {
        let id = unit.identity();
        if required.remove(&id) {
            support.insert(id, unit.clone());
        }
        ordinary.insert(unit.weak, unit);
    }
    if let Some(file) = previous.file.as_deref() {
        support.extend(codec::supporting(file, &mut required));
    }
    if !required.is_empty() {
        return Err(not_stored("a test column has no matching credited fold"));
    }
    Ok((ordinary, support, targets))
}
