//! The last credited fold per recipe in one checkout. The store authenticates it, and a reader
//! still has to rebuild live answers and look up the pass under the current marks.

mod codec;
#[cfg(test)]
mod tests;

use fastgate_answer::{MEMO_ENTRY_LEN, Memo, Moment, Stamp};
use fastgate_diag::{Diagnostic, codes::home::PASS_NOT_STORED};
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

    fn into_units(self) -> BTreeMap<Digest, SealedUnit> {
        self.file.map_or_else(BTreeMap::new, |file| {
            self.rows
                .into_iter()
                .filter_map(|(weak, row)| Some((weak, row.view(&file).to_owned(weak)?)))
                .collect()
        })
    }
}

impl SealedUnit {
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
) -> fastgate_diag::Result<()> {
    let mut units = units.into_iter().peekable();
    if units.peek().is_none() {
        return Ok(());
    }
    let mut state = SealState::read(store, checkout)?.into_units();
    state.extend(units.map(|unit| (unit.weak, unit)));
    let seal = codec::encode(checkout, state).map_err(|error| {
        Box::new(Diagnostic::error(
            &PASS_NOT_STORED,
            format!("the checkout's seal could not be encoded: {error}"),
        ))
    })?;
    store.write_seal(checkout, seal)
}
