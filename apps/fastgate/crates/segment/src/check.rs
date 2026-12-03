//! The checks that guard every header, page, block and file: SHA-256 with a domain tag, fed with
//! the cache crate's framing, an 8-byte little-endian length before every field.

use sha2::{Digest, Sha256};

pub(crate) struct Check(Sha256);

impl Check {
    /// A check whose first field is `tag`, so two kinds of check never share a digest.
    pub(crate) fn new(tag: &[u8]) -> Self {
        let mut check = Check(Sha256::new());
        check.field(tag);
        check
    }

    /// Adds one framed field.
    pub(crate) fn field(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    /// Adds bytes with no frame, for a check fed in pieces whose sizes the reader may not know.
    pub(crate) fn stream(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

/// Whether two digests are equal, comparing every byte whatever the first difference, so the time
/// taken does not tell a caller how much of an authentication code was right.
pub(crate) fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
