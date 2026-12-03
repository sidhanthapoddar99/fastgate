//! The home key, as the store uses it. The caller signs with the home's own key, so this crate never
//! reads the key: the strong key K is the key's code of a pass digest, and every stored record and
//! seal carries the key's code of its own digest. A file another home wrote, or bytes changed after
//! writing, fail their code and are never read as a pass.

use fastgate_tree::Digest;

/// What a code is made for. Each has its own tag, so a code made for one can never pass as another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Domain {
    /// The strong key K of a pass digest.
    PassKey,
    /// A record stored in a segment.
    Record,
    /// A checkout's seal.
    Seal,
}

impl Domain {
    /// The bytes a signer puts before the digest it signs.
    pub fn tag(self) -> &'static [u8] {
        match self {
            Domain::PassKey => b"fastgate tree pass key\0",
            Domain::Record => b"fastgate tree record\0",
            Domain::Seal => b"fastgate tree seal\0",
        }
    }
}

/// Signs digests with the home's key: an HMAC-SHA256 of the domain's tag followed by the digest.
pub trait Signer: Send + Sync {
    fn sign(&self, domain: Domain, digest: &[u8; 32]) -> [u8; 32];
}

/// K: the home key's code of a pass digest.
pub fn strong_key(signer: &dyn Signer, pass_digest: &Digest) -> Digest {
    Digest(signer.sign(Domain::PassKey, pass_digest.as_bytes()))
}

/// Whether two codes are equal, in time that does not depend on where they differ.
pub(crate) fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}
