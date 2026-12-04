//! One unit row points to a root row whose answer is the shape digest and whose spans select that
//! shape's saved labels and node digests. The authenticated segment holds the question topology.

use super::{SealedLabel, SealedUnit};
use fastgate_answer::{MEMO_ENTRY_LEN, Memo, Moment, STAMP_LEN, Stamp};
use fastgate_passes::Checkout;
use fastgate_segment::{Error, Node, Seal, SealBuilder, Span, Unit, Unsealed};
use fastgate_tree::{Digest, Projection};
use std::collections::BTreeMap;
use std::ops::Range;

const META_V1: &[u8] = b"fastgate folded answers\0\x01";
const META: &[u8] = b"fastgate folded answers\0\x02";

pub(super) fn encode(
    checkout: &Checkout,
    state: BTreeMap<Digest, SealedUnit>,
) -> Result<Unsealed, Error> {
    let mut seal = SealBuilder::new(&checkout.identity(), META);
    let (mut labels, mut nodes) = (0, 0);
    for (_, unit) in state {
        let root = add_unit(&mut seal, &unit, labels, nodes)?;
        labels += root.entries.count;
        nodes += 1 + root.children.count;
    }
    seal.finish()
}

fn add_unit(
    seal: &mut SealBuilder,
    unit: &SealedUnit,
    label: u32,
    node: u32,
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
        flags: u32::from(unit.projection == Projection::Raw),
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
    if !matches!(seal.meta(), META | META_V1) || seal.targets() != 0 {
        return None;
    }
    let mut state = BTreeMap::new();
    for index in 0..seal.units() {
        let unit = seal.unit(index)?;
        if state
            .insert(Digest(unit.w), Index::read(seal, unit)?)
            .is_some()
        {
            return None;
        }
    }
    Some(state)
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
    fn read(seal: &Seal, unit: Unit) -> Option<Self> {
        let root = seal.node(unit.root)?;
        let labels = range(root.entries)?;
        let nodes = range(root.children)?;
        if labels.is_empty() || root.label != labels.start || unit.root + 1 != nodes.start {
            return None;
        }
        Some(Self {
            shape: Digest(*seal.node_answer(unit.root)?),
            projection: match unit.flags {
                0 => Projection::Portable,
                1 => Projection::Raw,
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
        let walks = match self.file.label(id)?.first()? {
            1 => false,
            2 => true,
            3 if self.file.meta() == META => false,
            4 if self.file.meta() == META => true,
            _ => return None,
        };
        Some((Digest(*self.file.answer(id)?), walks))
    }

    pub(super) fn restore_memo(&self, memo: &mut Memo, before: &Moment) {
        if self.file.meta() != META {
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

fn read_label(seal: &Seal, id: u32) -> Option<(Option<SealedLabel>, Vec<u8>)> {
    let (kind, name) = seal.label(id)?.split_first()?;
    let (memo, name) = if matches!(kind, 3 | 4) {
        if seal.meta() != META {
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
