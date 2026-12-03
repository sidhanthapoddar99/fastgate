//! Opening a seal: one read of the whole file, its check, the caller's authentication code, the
//! layout rules, and then accessors that use the bytes in place.

use super::layout::{self, Column, HEADER, Layout, TRAILER};
use super::records::{NODE, Node, TARGET, TargetRow, UNIT, Unit};
use super::target::TestTarget;
use super::{ANSWER, CASE, MAX_SEAL, STAMP, validate};
use crate::check::same;
use crate::{Error, ReadAt, le};

/// An open seal whose check, authentication code and layout all held.
pub struct Seal {
    bytes: Vec<u8>,
    layout: Layout,
}

impl Seal {
    /// Reads the whole of `source` in one read and opens it. `mac_of` returns the authentication
    /// code a seal with the given digest must carry, the home key's HMAC of it.
    pub fn read<R: ReadAt + ?Sized>(
        source: &R,
        mac_of: impl FnOnce(&[u8; 32]) -> [u8; 32],
    ) -> Result<Seal, Error> {
        let size = source.size()?;
        let size = usize::try_from(size)
            .ok()
            .filter(|&s| s <= MAX_SEAL)
            .ok_or(Error::Limit("a seal over 256 MiB"))?;
        let mut bytes = vec![0u8; size];
        source.read_exact_at(&mut bytes, 0)?;
        Seal::open(bytes, mac_of)
    }

    /// Opens a seal held in memory. See [`Seal::read`].
    pub fn open(bytes: Vec<u8>, mac_of: impl FnOnce(&[u8; 32]) -> [u8; 32]) -> Result<Seal, Error> {
        if bytes.len() > MAX_SEAL {
            return Err(Error::Limit("a seal over 256 MiB"));
        }
        let body_len = bytes
            .len()
            .checked_sub(TRAILER)
            .filter(|&n| n >= HEADER)
            .ok_or(Error::Malformed("shorter than a seal header"))?;
        let (body, trailer) = bytes.split_at(body_len);
        let digest = layout::digest(body);
        if le::array::<32>(trailer, 0) != Some(&digest) {
            return Err(Error::Malformed("the seal fails its check"));
        }
        let stored =
            le::array::<32>(trailer, 32).ok_or(Error::Malformed("a short seal trailer"))?;
        if !same(&mac_of(&digest), stored) {
            return Err(Error::Unauthenticated);
        }
        let layout = layout::parse_header(body).map_err(Error::Malformed)?;
        validate::all(body, &layout).map_err(Error::Malformed)?;
        Ok(Seal { bytes, layout })
    }

    /// The digest the authentication code signs.
    pub fn digest(&self) -> [u8; 32] {
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&self.bytes[self.bytes.len() - TRAILER..][..32]);
        digest
    }

    pub fn identity(&self) -> &[u8] {
        self.column(Column::Identity)
    }

    pub fn meta(&self) -> &[u8] {
        self.column(Column::Meta)
    }

    pub fn labels(&self) -> u32 {
        self.layout.counts.labels
    }

    /// A label's name, or `None` past the last label.
    pub fn label(&self, id: u32) -> Option<&[u8]> {
        let starts = self.column(Column::LabelStarts);
        let names = self.column(Column::LabelBytes);
        let start = le::u32_at(starts, id as usize * 4)? as usize;
        let end = match id.checked_add(1).filter(|&next| next < self.labels()) {
            Some(next) => le::u32_at(starts, next as usize * 4)? as usize,
            None => names.len(),
        };
        names.get(start..end)
    }

    /// Every label's stamp, back to back, for a stat pass that compares them in order.
    pub fn stamps(&self) -> &[u8] {
        self.column(Column::Stamps)
    }

    pub fn stamp(&self, id: u32) -> Option<&[u8; STAMP]> {
        le::element(self.column(Column::Stamps), STAMP, id)?
            .try_into()
            .ok()
    }

    pub fn answer(&self, id: u32) -> Option<&[u8; ANSWER]> {
        le::element(self.column(Column::Answers), ANSWER, id)?
            .try_into()
            .ok()
    }

    pub fn nodes(&self) -> u32 {
        self.layout.counts.nodes
    }

    pub fn node(&self, id: u32) -> Option<Node> {
        Node::decode(le::element(self.column(Column::Nodes), NODE, id)?)
    }

    pub fn node_answer(&self, id: u32) -> Option<&[u8; ANSWER]> {
        le::element(self.column(Column::NodeAnswers), ANSWER, id)?
            .try_into()
            .ok()
    }

    pub fn units(&self) -> u32 {
        self.layout.counts.units
    }

    pub fn unit(&self, index: u32) -> Option<Unit> {
        Unit::decode(le::element(self.column(Column::Units), UNIT, index)?)
    }

    pub fn targets(&self) -> u32 {
        self.layout.counts.targets
    }

    /// A test target's cases and posting lists, or `None` past the last target.
    pub fn target(&self, index: u32) -> Option<TestTarget<'_>> {
        let row = TargetRow::decode(le::element(self.column(Column::Targets), TARGET, index)?)?;
        let cases = self.column(Column::Cases);
        let lists = self.column(Column::Lists);
        let case_end = row.cases.end_within(cases.len() / CASE)?;
        let list_end = row.lists.end_within(lists.len() / super::records::LIST)?;
        Some(TestTarget::new(
            row.key,
            &cases[row.cases.first as usize * CASE..case_end * CASE],
            &lists
                [row.lists.first as usize * super::records::LIST..list_end * super::records::LIST],
            self.column(Column::Postings),
        ))
    }

    fn column(&self, column: Column) -> &[u8] {
        self.layout.column(&self.bytes, column)
    }
}
