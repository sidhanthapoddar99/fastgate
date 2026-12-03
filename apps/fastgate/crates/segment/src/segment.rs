//! One segment file: an immutable set of records, each found from its key in about two reads.
//!
//! ```text
//! header       4 KiB: magic, format, generation, the section table, a check
//! data blocks  16 to 64 KiB: records in the order they were pushed
//!              one oversized record can occupy an extent of contiguous continuation blocks
//! index pages  4 KiB: up to 100 entries of a 32-byte key and an 8-byte place, a spill flag, a check
//! footer       the section table again, the whole-file check, a check of the footer
//! ```
//!
//! The page that holds a key is its leading bits scaled to the number of home pages, so a look-up
//! computes where to read. A page that overflows sets its spill flag and continues in the next
//! page; the writer adds pages until no chain is longer than four. Every page and block check is
//! salted with the segment's ID and its own position, so a page or a block moved or copied from
//! another segment fails its check.

mod block;
mod header;
mod page;
mod plan;
mod reader;
mod verify;
mod writer;

#[cfg(test)]
mod tests;

pub use reader::{Lookup, Segment};
pub use verify::Summary;
pub use writer::{SegmentWriter, Written};

/// A record's key. Keys are expected to be digests or HMAC outputs, so their leading bits spread
/// evenly over the index pages.
pub type Key = [u8; 32];

/// The size of the header, of every index page, and the unit data blocks are rounded to.
pub const PAGE: usize = 4096;
/// The entries one index page holds.
pub const PAGE_ENTRIES: usize = 100;
/// The longest spill chain a reader follows. A longer one reads as damage.
pub const MAX_CHAIN: usize = 4;
/// The size of a block for small records, also the minimum for a short tail.
pub const BLOCK_TARGET: usize = 16 * 1024;
/// The most bytes an ordinary data block or a continuation block occupies.
pub const BLOCK_MAX: usize = 64 * 1024;
/// The largest record bytes a segment stores.
pub const MAX_RECORD: usize = 16 << 20;
/// The most entries one key may hold in one segment.
pub const MAX_ENTRIES_PER_KEY: usize = 128;

/// Names one segment. The writer's caller chooses it, unique per file, and it salts every check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SegmentId(pub [u8; 16]);

/// Where a record sits: the first page and length in pages of its block or continued extent,
/// and the record's byte offset there. A seal may keep it to read a record in one read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place(u64);

impl Place {
    pub(crate) fn new(page: u32, pages: u16, offset: u16) -> Self {
        Place(u64::from(page) << 32 | u64::from(pages) << 16 | u64::from(offset))
    }

    /// The place as one number, for a caller that stores it.
    pub fn to_bits(self) -> u64 {
        self.0
    }

    /// A place from a stored number. A wrong number can only fail to find a record.
    pub fn from_bits(bits: u64) -> Self {
        Place(bits)
    }

    pub(crate) fn page(self) -> u32 {
        (self.0 >> 32) as u32
    }

    pub(crate) fn pages(self) -> u16 {
        (self.0 >> 16) as u16
    }

    pub(crate) fn offset(self) -> u16 {
        self.0 as u16
    }
}

/// One record read back: the kind its writer gave it, its key, its bytes and where it sits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub kind: u32,
    pub key: Key,
    pub bytes: Vec<u8>,
    pub place: Place,
}
