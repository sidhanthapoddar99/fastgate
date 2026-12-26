//! What Git says of the checkout beside its files, for a command that asks Git, and everything else
//! that a command could read there.

use super::Listing;
use crate::Unkeyable;
use crate::declared::refusal;
use crate::files::{Files, everything};
use crate::key::feed;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::Instant;

type Answer<T> = OnceLock<Result<T, Unkeyable>>;

#[derive(Default)]
pub(super) struct Refs {
    head: Answer<String>,
    branch: Answer<Vec<u8>>,
    tags: Answer<Vec<u8>>,
    selection: Answer<[u8; 32]>,
}

impl Refs {
    fn state(&self, files: &Files, branch: bool, all: bool) -> Result<[u8; 32], Unkeyable> {
        let repo = files.repo();
        let head = self.head.get_or_init(|| {
            repo.head()
                .map(Option::unwrap_or_default)
                .map_err(|_| refusal("Git could not say which commit HEAD is"))
        });
        let mut hash = Sha256::new();
        feed(
            &mut hash,
            b"head",
            head.as_ref().map_err(Clone::clone)?.as_bytes(),
        );
        if all {
            let args = [
                "for-each-ref",
                "--format=%(objectname) %(refname) %(symref)",
            ];
            let refs = repo
                .read(&args)
                .map_err(|_| refusal("Git could not list its refs"))?;
            feed(&mut hash, b"refs", &refs);
        } else {
            let tags = self.tags.get_or_init(|| {
                repo.read(&[
                    "for-each-ref",
                    "--format=%(objectname) %(refname)",
                    "refs/tags",
                ])
                .map_err(|_| refusal("Git could not list its tags"))
            });
            feed(&mut hash, b"tags", tags.as_ref().map_err(Clone::clone)?);
        }
        feed(&mut hash, b"staged", &files.staged());
        if branch {
            let name = self.branch.get_or_init(|| {
                std::fs::read(repo.git_dir.join("HEAD"))
                    .map_err(|_| refusal("Git's HEAD could not be read"))
            });
            feed(&mut hash, b"branch", name.as_ref().map_err(Clone::clone)?);
        }
        Ok(hash.finalize().into())
    }
}

impl Files {
    /// [`Listing::git_state`], for a look that no target asked for.
    pub fn git_state(&self, branch: bool) -> Result<[u8; 32], Unkeyable> {
        Refs::default().state(self, branch, false)
    }
}

impl Listing<'_> {
    /// The commit, tags, index and, when asked, current branch.
    pub fn git_state(&self, branch: bool) -> Result<[u8; 32], Unkeyable> {
        self.refs.state(&self.files, branch, false)
    }

    /// A comparison can use any local ref, even one named only at run time.
    pub fn git_selection(&self) -> Result<[u8; 32], Unkeyable> {
        self.refs
            .selection
            .get_or_init(|| self.refs.state(&self.files, true, true))
            .clone()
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
