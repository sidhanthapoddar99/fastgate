//! A seal: one checkout's last stamps and answers, as columns of fixed-width values that a reader
//! uses in place after one read of the whole file.
//!
//! ```text
//! header        magic, format, the counts, and each column's offset and length
//! identity      the checkout this seal belongs to, as its writer encodes it
//! meta          the writer's own facts, such as the boot and clock epoch of the stamps
//! label starts  4 bytes per label: where its name starts in the label bytes
//! label bytes   every label's name, back to back
//! stamps        80 bytes per label
//! answers       32 bytes per label
//! nodes         20 bytes per directory: its own label, its entries and its children as ranges
//! node answers  32 bytes per directory
//! units         128 bytes per unit: W, X, K, its root node and where its pass was found
//! targets       48 bytes per test target: its key, its range of cases and of posting lists
//! cases         64 bytes per case, a target's cases in blocks of 256
//! directory     12 bytes per posting list: a label and a range of postings
//! postings      2 bytes per posting: a case number inside its target
//! trailer       the digest of everything above, then the authentication code its writer chose
//! ```
//!
//! The digest is the file's check. The authentication code is the caller's HMAC of the digest with
//! the home's key, so the crate needs no key: the writer hands the caller the digest to sign, and
//! the reader asks the caller for the code a digest should carry. Every range is checked once when
//! the seal is opened, so the accessors never read past a column.

mod build;
mod layout;
mod open;
mod records;
mod target;
mod validate;

#[cfg(test)]
mod tests;

pub use build::{SealBuilder, Unsealed};
pub use open::Seal;
pub use records::{Node, Span, Unit};
pub use target::{Postings, TestTarget};

/// Bytes per stamp.
pub const STAMP: usize = 80;
/// Bytes per answer digest.
pub const ANSWER: usize = 32;
/// Bytes per test case record.
pub const CASE: usize = 64;
/// Cases per test block.
pub const CASE_BLOCK: usize = 256;
/// The most cases one target holds, because a posting is a 2-byte case number.
pub const MAX_CASES: usize = 1 << 16;
/// The largest seal the reader loads.
pub const MAX_SEAL: usize = 256 << 20;
