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
        // Git may answer a command from any entry in its worktree, even one
        // that this target would otherwise omit from its own file inventory.
        let mut missing = self.files.listed_kinds().filter(|(_, kind)| kind.is_none());
        if let Some((path, _)) = missing.next() {
            return Err(Unkeyable(format!(
                "Git can see `{path}`, which has no content in this checkout snapshot"
            )));
        }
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
        feed(&mut hash, b"worktree", &self.files.whole());
        if branch {
            let name = std::fs::read(self.place.repo.git_dir.join("HEAD"));
            feed(&mut hash, b"branch", &name.unwrap_or_default());
        }
        Ok(hash.finalize().into())
    }
}
