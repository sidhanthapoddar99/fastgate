//! The fixed-width records of a seal's columns, and their bytes.

use crate::le;
use crate::segment::{Place, SegmentId};

/// A range of IDs: the first and how many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub first: u32,
    pub count: u32,
}

impl Span {
    /// The end of the range, when it lies within `limit`.
    pub(crate) fn end_within(self, limit: usize) -> Option<usize> {
        let end = (self.first as usize).checked_add(self.count as usize)?;
        (end <= limit).then_some(end)
    }

    fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.first.to_le_bytes());
        out.extend_from_slice(&self.count.to_le_bytes());
    }

    fn decode(bytes: &[u8], at: usize) -> Option<Span> {
        Some(Span {
            first: le::u32_at(bytes, at)?,
            count: le::u32_at(bytes, at + 4)?,
        })
    }
}

/// One directory of the question tree: its own label, the labels of its entries and its child
/// directories. Children always come after their parent, so any walk down the tree ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub label: u32,
    pub entries: Span,
    pub children: Span,
}

pub(crate) const NODE: usize = 20;

impl Node {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.label.to_le_bytes());
        self.entries.encode(out);
        self.children.encode(out);
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Node> {
        Some(Node {
            label: le::u32_at(bytes, 0)?,
            entries: Span::decode(bytes, 4)?,
            children: Span::decode(bytes, 12)?,
        })
    }
}

/// One unit's last answer in this checkout: its recipe W, its answer root X, its strong key K,
/// the root node of its question tree, where its pass was found if it had one, and flags the
/// writer defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    pub w: [u8; 32],
    pub x: [u8; 32],
    pub k: [u8; 32],
    pub root: u32,
    pub pass: Option<(SegmentId, Place)>,
    pub flags: u32,
}

pub(crate) const UNIT: usize = 128;

impl Unit {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        for digest in [&self.w, &self.x, &self.k] {
            out.extend_from_slice(digest);
        }
        let (segment, place) = self
            .pass
            .map_or(([0u8; 16], 0), |(s, p)| (s.0, p.to_bits()));
        out.extend_from_slice(&segment);
        out.extend_from_slice(&place.to_le_bytes());
        out.extend_from_slice(&self.root.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
    }

    /// The unit, or `None` when its bytes are short or name a pass with no place.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Unit> {
        let segment = *le::array::<16>(bytes, 96)?;
        let place = le::u64_at(bytes, 112)?;
        let pass = match place {
            0 if segment == [0u8; 16] => None,
            0 => return None,
            bits => Some((SegmentId(segment), Place::from_bits(bits))),
        };
        Some(Unit {
            w: *le::array::<32>(bytes, 0)?,
            x: *le::array::<32>(bytes, 32)?,
            k: *le::array::<32>(bytes, 64)?,
            root: le::u32_at(bytes, 120)?,
            pass,
            flags: le::u32_at(bytes, 124)?,
        })
    }
}

/// A test target's row: its key, its cases and its posting lists.
pub(crate) struct TargetRow {
    pub key: [u8; 32],
    pub cases: Span,
    pub lists: Span,
}

pub(crate) const TARGET: usize = 48;

impl TargetRow {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.key);
        self.cases.encode(out);
        self.lists.encode(out);
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<TargetRow> {
        Some(TargetRow {
            key: *le::array::<32>(bytes, 0)?,
            cases: Span::decode(bytes, 32)?,
            lists: Span::decode(bytes, 40)?,
        })
    }
}

/// One posting list's row: the label it is for, and its range in the postings column.
pub(crate) struct ListRow {
    pub label: u32,
    pub postings: Span,
}

pub(crate) const LIST: usize = 12;

impl ListRow {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.label.to_le_bytes());
        self.postings.encode(out);
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<ListRow> {
        Some(ListRow {
            label: le::u32_at(bytes, 0)?,
            postings: Span::decode(bytes, 4)?,
        })
    }
}
