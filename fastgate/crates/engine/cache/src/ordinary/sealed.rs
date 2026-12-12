//! A record of the results cache carries the digest of its own bytes.
//!
//! Records are written with no wait for the disk. After a power cut one can come back empty, cut
//! short or holding what its blocks held before, and a pass must never rest on such bytes. A file
//! whose digest differs therefore reads as no record at all.

use fastgate_base::hex;
use sha2::{Digest, Sha256};

/// The digest in hex and the newline after it.
pub(super) const HEAD: usize = 65;

pub(super) fn seal(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEAD + data.len());
    out.extend_from_slice(hex::encode(Sha256::digest(data)).as_bytes());
    out.push(b'\n');
    out.extend_from_slice(data);
    out
}

pub(super) fn open(bytes: &[u8]) -> Option<&[u8]> {
    let (head, data) = bytes.split_at_checked(HEAD)?;
    let (digest, newline) = head.split_at(HEAD - 1);
    (newline == b"\n" && digest == hex::encode(Sha256::digest(data)).as_bytes()).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_bytes_open() {
        let sealed = seal(br#"{"a":1}"#);
        assert_eq!(open(&sealed), Some(&br#"{"a":1}"#[..]));
        assert_eq!(open(&seal(b"")), Some(&b""[..]));
        for cut in 0..sealed.len() {
            assert_eq!(open(&sealed[..cut]), None, "cut at {cut}");
            let mut holed = sealed.clone();
            holed[cut..].fill(0);
            assert_eq!(open(&holed), None, "zeros from {cut}");
        }
        assert_eq!(open(br#"{"a":1}"#), None, "a record with no digest");
    }
}
