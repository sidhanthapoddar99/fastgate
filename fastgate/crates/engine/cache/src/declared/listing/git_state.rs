//! What Git says of the checkout beside its files, for a command that asks Git.

use super::Listing;
use crate::Unkeyable;
use crate::declared::refusal;
use crate::key::feed;
use sha2::{Digest, Sha256};

impl Listing<'_> {
    /// What Git says of this checkout beside its files: the commit of HEAD, the tags, what is
    /// staged, and with `branch` the name of the branch. Every answer about the state of the tree
    /// follows from these and the files, so Git is not asked to compare them again.
    pub fn git_state(&self, branch: bool) -> Result<[u8; 32], Unkeyable> {
        // The target key already includes its own working files. Git
        // history, refs and the index are separate inputs of Git commands.
        let refs = self.refs.get_or_init(|| {
            let repo = &self.place.repo;
            let failed = || refusal("Git could not say which commit HEAD is");
            let head = repo.head().map_err(|_| failed())?.unwrap_or_default();
            let tags = [
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/tags",
            ];
            Ok((head, repo.read(&tags).map_err(|_| failed())?))
        });
        let (head, tags) = refs.as_ref().map_err(Clone::clone)?;
        let mut hash = Sha256::new();
        feed(&mut hash, b"head", head.as_bytes());
        feed(&mut hash, b"tags", tags);
        feed(&mut hash, b"staged", &self.files.staged());
        if branch {
            let name = std::fs::read(self.place.repo.git_dir.join("HEAD"));
            feed(&mut hash, b"branch", &name.unwrap_or_default());
        }
        Ok(hash.finalize().into())
    }
}
