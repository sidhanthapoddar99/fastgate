//! Building a seal: values go into their columns as they are added, and the finished bytes are
//! checked by the same rules a reader applies, so a writer cannot make a seal a reader refuses.

use super::layout::{self, COLUMNS, Column, Counts, TRAILER};
use super::records::{ListRow, Node, Span, TargetRow, Unit};
use super::validate;
use super::{ANSWER, CASE, MAX_CASES, MAX_SEAL, STAMP};
use crate::Error;

/// Collects a seal's values. Labels, nodes and units take the next ID in the order they are added.
pub struct SealBuilder {
    counts: Counts,
    columns: [Vec<u8>; COLUMNS],
}

/// A finished seal still waiting for its authentication code.
pub struct Unsealed {
    body: Vec<u8>,
    digest: [u8; 32],
}

impl SealBuilder {
    /// A seal for the checkout `identity` describes, with the writer's own `meta` facts.
    pub fn new(identity: &[u8], meta: &[u8]) -> Self {
        let mut columns: [Vec<u8>; COLUMNS] = Default::default();
        columns[Column::Identity as usize] = identity.to_vec();
        columns[Column::Meta as usize] = meta.to_vec();
        SealBuilder {
            counts: Counts::default(),
            columns,
        }
    }

    /// Adds a label with its stamp and answer digest, and returns its ID.
    pub fn label(
        &mut self,
        name: &[u8],
        stamp: &[u8; STAMP],
        answer: &[u8; ANSWER],
    ) -> Result<u32, Error> {
        let id = self.counts.labels;
        let next = id
            .checked_add(1)
            .ok_or(Error::Limit("more than 2^32 labels"))?;
        let start = u32::try_from(self.col(Column::LabelBytes).len())
            .map_err(|_| Error::Limit("label names over 4 GiB"))?;
        self.col(Column::LabelStarts)
            .extend_from_slice(&start.to_le_bytes());
        self.col(Column::LabelBytes).extend_from_slice(name);
        self.col(Column::Stamps).extend_from_slice(stamp);
        self.col(Column::Answers).extend_from_slice(answer);
        self.counts.labels = next;
        Ok(id)
    }

    /// Adds a directory node with its answer digest, and returns its ID.
    pub fn node(&mut self, node: &Node, answer: &[u8; ANSWER]) -> Result<u32, Error> {
        let id = self.counts.nodes;
        self.counts.nodes = id
            .checked_add(1)
            .ok_or(Error::Limit("more than 2^32 nodes"))?;
        node.encode(self.col(Column::Nodes));
        self.col(Column::NodeAnswers).extend_from_slice(answer);
        Ok(id)
    }

    /// Adds a unit's last answer.
    pub fn unit(&mut self, unit: &Unit) -> Result<(), Error> {
        self.counts.units = self
            .counts
            .units
            .checked_add(1)
            .ok_or(Error::Limit("more than 2^32 units"))?;
        unit.encode(self.col(Column::Units));
        Ok(())
    }

    /// Adds a test target: its key, its case records in inventory order, and for each label its
    /// cases' numbers. The lists must be in ascending label order, and each list ascending.
    pub fn target(
        &mut self,
        key: &[u8; 32],
        cases: &[[u8; CASE]],
        lists: &[(u32, &[u16])],
    ) -> Result<(), Error> {
        if cases.len() > MAX_CASES {
            return Err(Error::Limit("more than 65,536 cases in one target"));
        }
        let row = TargetRow {
            key: *key,
            cases: self.span(Column::Cases, CASE, cases.len())?,
            lists: self.span(Column::Lists, super::records::LIST, lists.len())?,
        };
        for case in cases {
            self.col(Column::Cases).extend_from_slice(case);
        }
        for &(label, postings) in lists {
            let list = ListRow {
                label,
                postings: self.span(Column::Postings, 2, postings.len())?,
            };
            list.encode(self.col(Column::Lists));
            for posting in postings {
                self.col(Column::Postings)
                    .extend_from_slice(&posting.to_le_bytes());
            }
        }
        self.counts.targets = self
            .counts
            .targets
            .checked_add(1)
            .ok_or(Error::Limit("more than 2^32 targets"))?;
        row.encode(self.col(Column::Targets));
        Ok(())
    }

    /// Assembles the seal and checks it as a reader would.
    pub fn finish(self) -> Result<Unsealed, Error> {
        let lens = self.columns.each_ref().map(Vec::len);
        let total = lens
            .iter()
            .try_fold(layout::HEADER + TRAILER, |sum, len| sum.checked_add(*len));
        if total.is_none_or(|total| total > MAX_SEAL) {
            return Err(Error::Limit("a seal over 256 MiB"));
        }
        let mut body = layout::encode_header(&self.counts, &lens);
        for column in &self.columns {
            body.extend_from_slice(column);
        }
        let layout = layout::parse_header(&body).map_err(Error::Malformed)?;
        validate::all(&body, &layout).map_err(Error::Malformed)?;
        let digest = layout::digest(&body);
        Ok(Unsealed { body, digest })
    }

    fn col(&mut self, column: Column) -> &mut Vec<u8> {
        &mut self.columns[column as usize]
    }

    /// The span the next `count` values of `width` bytes will take in `column`.
    fn span(&self, column: Column, width: usize, count: usize) -> Result<Span, Error> {
        let first = self.columns[column as usize].len() / width;
        let wide = |_| Error::Limit("a column with more than 2^32 values");
        Ok(Span {
            first: u32::try_from(first).map_err(wide)?,
            count: u32::try_from(count).map_err(wide)?,
        })
    }
}

impl Unsealed {
    /// The digest the caller signs with the home's key.
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// The seal's bytes, ending with the digest and the caller's authentication code.
    pub fn seal(self, mac: &[u8; 32]) -> Vec<u8> {
        let mut bytes = self.body;
        bytes.extend_from_slice(&self.digest);
        bytes.extend_from_slice(mac);
        bytes
    }
}
