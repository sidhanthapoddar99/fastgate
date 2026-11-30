//! Versioned directory records supplied by the immutable FUSE view.

use rustix::io::{Errno, Result};
use sha2::{Digest, Sha256};
use std::path::Path;

const POLICY: &[u8] = b"fast-gate:fuse-directory-projection:v1";
pub(super) const ROOT_INODE: u64 = 1;

/// Proof of the policy used to produce the entered view's directory records.
///
/// V1 emits the FUSE root inode 1. Other inode numbers use the relative path bytes and
/// the manifest entry identity. Dot and dot-dot precede children sorted by raw name bytes.
/// Each entry's seek cookie is its one-based position in that listing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryProjection {
    digest: [u8; 32],
}

impl DirectoryProjection {
    pub(super) fn current() -> Self {
        Self {
            digest: Sha256::digest(POLICY).into(),
        }
    }

    pub const fn version(self) -> u32 {
        1
    }

    pub const fn digest(self) -> [u8; 32] {
        self.digest
    }
}

pub(super) fn inode(path: &Path, facts: Option<[u8; 32]>) -> Result<u64> {
    if path.as_os_str().is_empty() {
        return Ok(ROOT_INODE);
    }
    let facts = facts.ok_or(Errno::STALE)?;
    let path = path.as_os_str().as_encoded_bytes();
    let mut hash = Sha256::new();
    hash.update(POLICY);
    hash.update((path.len() as u64).to_be_bytes());
    hash.update(path);
    hash.update(facts);
    let digest = hash.finalize();
    let inode = u64::from_be_bytes(digest[..8].try_into().expect("eight SHA-256 bytes"));
    if inode <= ROOT_INODE {
        return Err(Errno::OVERFLOW);
    }
    Ok(inode)
}
