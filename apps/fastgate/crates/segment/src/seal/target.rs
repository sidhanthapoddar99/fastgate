//! One test target inside a seal: its case records in blocks of 256, and for each label the cases
//! that asked it.

use super::records::{LIST, ListRow};
use super::{CASE, CASE_BLOCK};
use crate::le;

/// A test target's slice of the seal. Its ranges were checked when the seal was opened.
#[derive(Clone, Copy, Debug)]
pub struct TestTarget<'a> {
    key: [u8; 32],
    cases: &'a [u8],
    lists: &'a [u8],
    postings: &'a [u8],
}

/// The ascending case numbers of one posting list.
#[derive(Clone, Copy, Debug, Default)]
pub struct Postings<'a>(&'a [u8]);

impl<'a> TestTarget<'a> {
    pub(crate) fn new(key: [u8; 32], cases: &'a [u8], lists: &'a [u8], postings: &'a [u8]) -> Self {
        TestTarget {
            key,
            cases,
            lists,
            postings,
        }
    }

    pub fn key(&self) -> &[u8; 32] {
        &self.key
    }

    /// How many cases the target holds.
    pub fn cases(&self) -> u32 {
        (self.cases.len() / CASE) as u32
    }

    /// One case's record, or `None` past the last case.
    pub fn case(&self, number: u32) -> Option<&'a [u8; CASE]> {
        le::element(self.cases, CASE, number)?.try_into().ok()
    }

    /// How many blocks of up to 256 cases the target holds.
    pub fn blocks(&self) -> u32 {
        self.cases().div_ceil(CASE_BLOCK as u32)
    }

    /// The records of block `index`: 256 cases, or fewer in the last block.
    pub fn block(&self, index: u32) -> Option<&'a [u8]> {
        let start = (index as usize).checked_mul(CASE_BLOCK * CASE)?;
        let end = start.checked_add(CASE_BLOCK * CASE)?.min(self.cases.len());
        self.cases.get(start..end).filter(|block| !block.is_empty())
    }

    /// How many labels have a posting list in this target.
    pub fn lists(&self) -> u32 {
        (self.lists.len() / LIST) as u32
    }

    /// The `index`-th posting list in label order, with its label.
    pub fn list(&self, index: u32) -> Option<(u32, Postings<'a>)> {
        let row = ListRow::decode(le::element(self.lists, LIST, index)?)?;
        Some((row.label, self.slice(&row)))
    }

    /// The cases that asked `label`; empty when none did.
    pub fn postings(&self, label: u32) -> Postings<'a> {
        self.posting_list(label).unwrap_or_default()
    }

    /// The stored list for `label`, including an explicitly empty list, or `None` if absent.
    pub fn posting_list(&self, label: u32) -> Option<Postings<'a>> {
        let (mut low, mut high) = (0u32, self.lists());
        while low < high {
            let middle = low + (high - low) / 2;
            let row = le::element(self.lists, LIST, middle).and_then(ListRow::decode)?;
            match row.label.cmp(&label) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(self.slice(&row)),
            }
        }
        None
    }

    fn slice(&self, row: &ListRow) -> Postings<'a> {
        let start = row.postings.first as usize * 2;
        let end = start + row.postings.count as usize * 2;
        Postings(self.postings.get(start..end).unwrap_or(&[]))
    }
}

impl<'a> Postings<'a> {
    pub fn len(&self) -> usize {
        self.0.len() / 2
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether this sorted list contains `case`.
    pub fn contains(&self, case: u16) -> bool {
        self.0
            .as_chunks::<2>()
            .0
            .binary_search_by_key(&case, |bytes| u16::from_le_bytes(*bytes))
            .is_ok()
    }

    pub fn iter(&self) -> impl Iterator<Item = u16> + 'a + use<'a> {
        self.0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
    }
}
