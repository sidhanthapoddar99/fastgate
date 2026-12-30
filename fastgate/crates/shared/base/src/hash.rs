//! Length-prefixed fields in a digest.

use sha2::{Digest, Sha256};

/// The length keeps adjacent fields distinct, including empty ones.
pub fn feed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_field_starts_with_its_byte_count_as_eight_little_endian_bytes() {
        let mut hash = Sha256::new();
        feed(&mut hash, b"");
        feed(&mut hash, b"a\0\xff");
        let bytes = b"\0\0\0\0\0\0\0\0\x03\0\0\0\0\0\0\0a\0\xff";
        assert_eq!(hash.finalize(), Sha256::digest(bytes));
    }
}
