//! One unit row points to a root row whose answer is the shape digest and whose spans select that
//! shape's saved labels and node digests. The authenticated segment holds the question topology.

use super::cut::{self, CutUnit, LabelOwner, Metadata, TargetRows};
use super::{SealedLabel, SealedUnit};
use fastgate_answer::{MEMO_ENTRY_LEN, Memo, Moment, STAMP_LEN, Stamp};
use fastgate_passes::Checkout;
use fastgate_segment::{Error, Node, Seal, SealBuilder, Span, Unit, Unsealed};
use fastgate_tree::{Digest, Projection};
use std::collections::BTreeMap;
use std::ops::Range;

const RAW: u32 = 1;
const CASE_ONLY: u32 = 2;

pub(super) fn encode(
    checkout: &Checkout,
    state: BTreeMap<Digest, SealedUnit>,
    support: BTreeMap<CutUnit, SealedUnit>,
    targets: &TargetRows,
) -> Result<Unsealed, Error> {
    let meta = Metadata::write(targets)?;
    let mut seal = SealBuilder::new(&checkout.identity(), &meta);
    let mut units = UnitLocations::default();
    for unit in state.into_values() {
        units.add(&mut seal, &unit, false)?;
    }
    for (id, unit) in support {
        if !units.addresses.contains_key(&id) {
            units.add(&mut seal, &unit, true)?;
        }
    }
    cut::write_targets(&mut seal, targets, &units.addresses)?;
    seal.finish()
}

#[derive(Default)]
struct UnitLocations {
    labels: u32,
    nodes: u32,
    row: u32,
    addresses: BTreeMap<CutUnit, UnitAddress>,
}

pub(super) struct UnitAddress {
    pub row: u32,
    pub labels: Span,
}

impl UnitLocations {
    fn add(
        &mut self,
        seal: &mut SealBuilder,
        unit: &SealedUnit,
        case_only: bool,
    ) -> Result<(), Error> {
        let root = add_unit(seal, unit, self.labels, self.nodes, case_only)?;
        self.addresses.insert(
            unit.identity(),
            UnitAddress {
                row: self.row,
                labels: root.entries,
            },
        );
        self.labels += root.entries.count;
        self.nodes += 1 + root.children.count;
        self.row += 1;
        Ok(())
    }
}

fn add_unit(
    seal: &mut SealBuilder,
    unit: &SealedUnit,
    label: u32,
    node: u32,
    case_only: bool,
) -> Result<Node, Error> {
    let root = Node {
        label,
        entries: span(label, unit.labels.len())?,
        children: span(node + 1, unit.nodes.len())?,
    };
    for (name, answer) in unit.names.iter().zip(&unit.labels) {
        add_label(seal, name, answer.as_ref())?;
    }
    let id = seal.node(&root, unit.shape.as_bytes())?;
    let row = Node {
        label,
        entries: Span::default(),
        children: Span::default(),
    };
    for digest in &unit.nodes {
        seal.node(&row, digest.unwrap_or_default().as_bytes())?;
    }
    seal.unit(&Unit {
        w: unit.weak.0,
        x: unit.answers.0,
        k: unit.key.0,
        root: id,
        pass: None,
        flags: (u32::from(unit.projection == Projection::Raw) * RAW)
            | (u32::from(case_only) * CASE_ONLY),
    })?;
    Ok(root)
}

fn add_label(
    seal: &mut SealBuilder,
    name: &[u8],
    answer: Option<&SealedLabel>,
) -> Result<(), Error> {
    let memo = answer.and_then(|answer| answer.memo.as_ref());
    let mut named = Vec::with_capacity(name.len() + 1 + memo.map_or(0, |bytes| bytes.len()));
    let kind = answer.map_or(0, |answer| if answer.walks { 2 } else { 1 });
    named.push(kind + 2 * u8::from(memo.is_some()));
    if let Some(bytes) = memo {
        named.extend_from_slice(bytes);
    }
    named.extend_from_slice(name);
    let stamp = answer
        .and_then(|answer| answer.stamp)
        .map_or([0; STAMP_LEN], |stamp| stamp.to_bytes());
    let own = answer.map_or(Digest::default(), |answer| answer.own);
    seal.label(&named, &stamp, own.as_bytes())?;
    Ok(())
}

fn span(first: u32, count: usize) -> Result<Span, Error> {
    let count = u32::try_from(count).map_err(|_| Error::Limit("too many answers in a seal"))?;
    first
        .checked_add(count)
        .ok_or(Error::Limit("too many answers in a seal"))?;
    Ok(Span { first, count })
}

pub(super) fn index(seal: &Seal) -> Option<BTreeMap<Digest, Index>> {
    if !cut::supported(seal) {
        return None;
    }
    let mut state = BTreeMap::new();
    for index in 0..seal.units() {
        let unit = seal.unit(index)?;
        let saved = Index::read(seal, unit)?;
        if unit.flags & CASE_ONLY != 0 {
            if seal.targets() == 0 {
                return None;
            }
            continue;
        }
        if state.insert(Digest(unit.w), saved).is_some() {
            return None;
        }
    }
    Some(state)
}

pub(super) fn label_owners(seal: &Seal) -> Option<Vec<LabelOwner>> {
    let mut labels = Vec::new();
    for row in 0..seal.units() {
        let saved = Index::read(seal, seal.unit(row)?)?;
        labels.push((
            saved.labels,
            CutUnit::read(seal, row)?,
            saved.projection,
            row,
        ));
    }
    labels.sort_unstable_by_key(|(span, _, _, _)| span.start);
    if labels
        .windows(2)
        .any(|pair| pair[0].0.end > pair[1].0.start)
    {
        return None;
    }
    Some(labels)
}

pub(super) fn supporting(
    seal: &Seal,
    wanted: &mut std::collections::BTreeSet<CutUnit>,
) -> BTreeMap<CutUnit, SealedUnit> {
    let mut units = BTreeMap::new();
    for row in 0..seal.units() {
        if wanted.is_empty() {
            break;
        }
        if let Some(id) = CutUnit::read(seal, row)
            && wanted.contains(&id)
            && let Some(unit) = seal
                .unit(row)
                .and_then(|unit| Index::read(seal, unit))
                .and_then(|index| index.view(seal).to_owned(id.weak))
        {
            wanted.remove(&id);
            units.insert(id, unit);
        }
    }
    units
}

pub(super) struct Index {
    shape: Digest,
    projection: Projection,
    labels: Range<u32>,
    nodes: Range<u32>,
    answers: Digest,
    key: Digest,
}

impl Index {
    pub(super) fn read(seal: &Seal, unit: Unit) -> Option<Self> {
        let root = seal.node(unit.root)?;
        let labels = range(root.entries)?;
        let nodes = range(root.children)?;
        if labels.is_empty() || root.label != labels.start || unit.root + 1 != nodes.start {
            return None;
        }
        Some(Self {
            shape: Digest(*seal.node_answer(unit.root)?),
            projection: match unit.flags & !CASE_ONLY {
                0 => Projection::Portable,
                RAW => Projection::Raw,
                _ => return None,
            },
            labels,
            nodes,
            answers: Digest(unit.x),
            key: Digest(unit.k),
        })
    }

    pub(super) fn view<'a>(&'a self, file: &'a Seal) -> SealedView<'a> {
        SealedView {
            file,
            row: self,
            shape: self.shape,
            projection: self.projection,
        }
    }
}

pub(crate) struct SealedView<'a> {
    file: &'a Seal,
    row: &'a Index,
    pub(crate) shape: Digest,
    pub(crate) projection: Projection,
}

impl SealedView<'_> {
    pub(crate) fn label_count(&self) -> usize {
        self.row.labels.len()
    }

    pub(crate) fn node_count(&self) -> usize {
        self.row.nodes.len()
    }

    pub(crate) fn label(&self, index: usize) -> Option<(Digest, bool)> {
        let id = self.row.labels.clone().nth(index)?;
        label_answer(self.file, id)
    }

    pub(super) fn restore_memo(&self, memo: &mut Memo, before: &Moment) {
        if !cut::stores_memos(self.file) {
            return;
        }
        for id in self.row.labels.clone() {
            let Some((3 | 4, bytes)) = self.file.label(id).and_then(<[u8]>::split_first) else {
                continue;
            };
            let Some(saved) = bytes.first_chunk::<MEMO_ENTRY_LEN>() else {
                continue;
            };
            if let Some(stamp) = self.file.stamp(id).and_then(Stamp::from_bytes) {
                // A conflicting observation poisons just this stamp, forcing a current read.
                let _ = memo.restore(stamp, saved, before);
            }
        }
    }

    pub(crate) fn node(&self, index: usize) -> Option<Digest> {
        let id = self.row.nodes.clone().nth(index)?;
        let answer = self.file.node_answer(id)?;
        (answer != &[0; 32]).then_some(Digest(*answer))
    }

    pub(super) fn to_owned(&self, weak: Digest) -> Option<SealedUnit> {
        let labels = self.row.labels.clone().map(|id| read_label(self.file, id));
        let (labels, names) = labels.collect::<Option<Vec<_>>>()?.into_iter().unzip();
        Some(SealedUnit {
            shape: self.shape,
            projection: self.projection,
            labels,
            nodes: (0..self.node_count()).map(|i| self.node(i)).collect(),
            weak,
            answers: self.row.answers,
            key: self.row.key,
            names,
        })
    }
}

pub(super) fn label_answer(seal: &Seal, id: u32) -> Option<(Digest, bool)> {
    let (&kind, name) = seal.label(id)?.split_first()?;
    let walks = match kind {
        1 | 2 => kind == 2,
        3 | 4 if cut::stores_memos(seal) && name.len() >= MEMO_ENTRY_LEN => kind == 4,
        _ => return None,
    };
    Some((Digest(*seal.answer(id)?), walks))
}

fn read_label(seal: &Seal, id: u32) -> Option<(Option<SealedLabel>, Vec<u8>)> {
    let (kind, name) = seal.label(id)?.split_first()?;
    let (memo, name) = if matches!(kind, 3 | 4) {
        if !cut::stores_memos(seal) {
            return None;
        }
        let (memo, name) = name.split_first_chunk::<MEMO_ENTRY_LEN>()?;
        (Some(*memo), name)
    } else {
        (None, name)
    };
    let label = match kind {
        0 => None,
        1..=4 => {
            let bytes = seal.stamp(id)?;
            let stamp = if bytes == &[0; STAMP_LEN] {
                None
            } else {
                Some(Stamp::from_bytes(bytes)?)
            };
            Some(SealedLabel {
                own: Digest(*seal.answer(id)?),
                stamp,
                walks: matches!(kind, 2 | 4),
                memo,
            })
        }
        _ => return None,
    };
    Some((label, name.to_vec()))
}

fn range(span: Span) -> Option<Range<u32>> {
    Some(span.first..span.first.checked_add(span.count)?)
}
