//! The byte layouts of the shared pass store's files, with no directory handling.
//!
//! A segment is one immutable file: a 4 KiB header, data blocks, 4 KiB index pages found from a
//! key's leading bits, spill chains of at most four pages, and a footer with its checks. A key may
//! hold several entries. A seal, the per-checkout cache of stamps and answers, is stored as
//! columns: labels, 80-byte stamps, 32-byte answer digests, nodes, units and test blocks.
//!
//! Every read is a positioned read of an exact length into a slice whose bounds are checked first,
//! so a short, torn or hostile file is an error and never a wrong value. Nothing is memory-mapped,
//! because the workspace forbids unsafe code.

mod check;
mod error;
mod le;
mod read_at;
#[cfg(test)]
#[path = "../tests/common/rng.rs"]
mod rng;
pub mod seal;
pub mod segment;

pub use error::Error;
pub use read_at::ReadAt;
pub use seal::{Node, Postings, Seal, SealBuilder, Span, TestTarget, Unit, Unsealed};
pub use segment::{
    Key, Lookup, Place, Record, Segment, SegmentId, SegmentWriter, Summary, Written,
};
