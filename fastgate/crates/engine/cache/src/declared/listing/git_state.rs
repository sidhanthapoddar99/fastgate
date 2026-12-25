//! What Git says of the checkout beside its files, for a command that asks Git, and everything else
//! that a command could read there.

use super::Listing;
use crate::Unkeyable;
use crate::declared::refusal;
use crate::files::{Files, everything};
use crate::key::feed;
use fastgate_workspace::git::Repo;
use sha2::{Digest, Sha256};
use std::time::Instant;

/// The commit of HEAD, and the tags.
pub(super) type Refs = (String, Vec<u8>);

fn refs(repo: &Repo) -> Result<Refs, Unkeyable> {
    let failed = || refusal("Git could not say which commit HEAD is");
    let head = repo.head().map_err(|_| failed())?.unwrap_or_default();
    let tags = [
        "for-each-ref",
        "--format=%(objectname) %(refname)",
        "refs/tags",
    ];
    Ok((head, repo.read(&tags).map_err(|_| failed())?))
}

fn state(files: &Files, (head, tags): &Refs, branch: bool) -> [u8; 32] {
    let mut hash = Sha256::new();
    feed(&mut hash, b"head", head.as_bytes());
    feed(&mut hash, b"tags", tags);
    feed(&mut hash, b"staged", &files.staged());
    if branch {
        let name = std::fs::read(files.repo().git_dir.join("HEAD"));
        feed(&mut hash, b"branch", &name.unwrap_or_default());
    }
    hash.finalize().into()
}

impl Files {
    /// [`Listing::git_state`], for a look that no target asked for.
    pub fn git_state(&self, branch: bool) -> Result<[u8; 32], Unkeyable> {
        Ok(state(self, &refs(self.repo())?, branch))
    }
}

impl Listing<'_> {
    /// What Git says of this checkout beside its files: the commit of HEAD, the tags, what is
    /// staged, and with `branch` the name of the branch. Every answer about the state of the tree
    /// follows from these and the files, so Git is not asked to compare them again.
    pub fn git_state(&self, branch: bool) -> Result<[u8; 32], Unkeyable> {
        // The target key already includes its own working files. Git
        // history, refs and the index are separate inputs of Git commands.
        let refs = self.refs.get_or_init(|| refs(&self.place.repo));
        let refs = refs.as_ref().map_err(Clone::clone)?;
        Ok(state(&self.files, refs, branch))
    }

    /// Everything of this checkout that a command could read, as facts of a key: the listed files
    /// by their bytes, the ignored ones by their stamps, Git's own state, the checkout's place and
    /// this program. It is taken once for the moment.
    pub fn everything(&self, until: Instant) -> Result<Vec<(String, String)>, Unkeyable> {
        let look = || {
            let files = self.files();
            let ignored = files.every_ignored(&*self.ignored_entries(until)?, until)?;
            let git = everything::git::state(&self.place.repo, until)?;
            let program = everything::program();
            let program = program.ok_or_else(|| refusal("this program's own file is not there"))?;
            // Times and file numbers never match between two checkouts, and neither may a pass.
            let place = Sha256::digest(files.root().as_os_str().as_encoded_bytes());
            let facts = [
                ("every listed file", files.whole()),
                ("every ignored file", ignored),
                ("Git's own state", git),
                ("the checkout's place", place.into()),
                ("the fastgate program", program),
            ];
            let named = |(name, digest): (&str, [u8; 32])| {
                (name.to_owned(), fastgate_base::hex::encode(digest))
            };
            Ok(facts.map(named).to_vec())
        };
        self.everything.get_or_init(look).clone()
    }
}
