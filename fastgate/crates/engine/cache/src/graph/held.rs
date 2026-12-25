//! Whether a build folder still holds the build that the tests of a result came from.

use super::row::checkout;
use fastgate_base::fs::regular;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// No file that says such a thing is longer.
const LONGEST: usize = 1 << 20;

/// Files that say so for one checkout, while each has the content of its digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Held {
    checkout: [u8; 16],
    signs: Vec<(String, [u8; 32])>,
}

impl Held {
    /// `None` when there is no such file, or when one has a name that is no text.
    pub(super) fn new(root: &Path, signs: &[(PathBuf, [u8; 32])]) -> Option<Self> {
        let named = signs
            .iter()
            .map(|(path, digest)| Some((path.to_str()?.to_owned(), *digest)));
        let signs: Vec<_> = named.collect::<Option<_>>()?;
        (!signs.is_empty()).then(|| Self {
            checkout: checkout(root).0,
            signs,
        })
    }

    /// Whether the checkout at `root` finds each of the files as it was.
    pub(super) fn stands(&self, root: &Path) -> bool {
        let is_same = |(path, digest): &(String, [u8; 32])| {
            let now = regular::read(Path::new(path), LONGEST);
            now.is_ok_and(|now| now.is_some_and(|now| Sha256::digest(now)[..] == digest[..]))
        };
        self.checkout == checkout(root).0 && self.signs.iter().all(is_same)
    }
}
