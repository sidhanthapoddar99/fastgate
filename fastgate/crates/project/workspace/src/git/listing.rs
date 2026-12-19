//! Where a checkout is and what Git lists in it, asked once in a process for the readers that take
//! the checkout as the process first found it.
//!
//! A process keeps its first open of each folder that succeeded. Where a checkout's top, Git
//! folder and index are does not change under a run unless the checkout itself is replaced, and the
//! check that it was not opens it again.
//!
//! A listing holds the index entries as `git ls-files -z -v -s` prints them and the files Git
//! would add, as `git ls-files -z --others --exclude-standard` prints them, both read from one
//! index. The process keeps the listing of each checkout while the index file is the one it was
//! read from: a commit, a checkout, a merge or a `git add` replaces that file, and the next reader
//! lists again. So the index entries in a kept listing are the ones Git would list now. The files
//! Git would add are not: one that came since the listing, or that an ignore rule let in since, is
//! missing, and one that went or that a rule left out since is still there. So a reader that takes
//! them holds no answer on them alone: the look that confirms a stored pass and the look after a
//! run list again, and a reader that only orders work may take them as they are.

use super::Repo;
use fastgate_base::fs::inspect::Identity;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// One listing of a checkout, each part as Git printed it, with paths relative to the top.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LsFiles {
    /// `<tag> <mode> <blob> <stage>\t<path>` and a NUL for each index entry.
    pub tracked: Vec<u8>,
    /// Each file Git would add, and a NUL.
    pub untracked: Vec<u8>,
}

impl LsFiles {
    /// The path of each index entry, relative to the top. `None` when Git printed a record of
    /// another form or a path that is not UTF-8.
    fn tracked_names(&self) -> Option<Vec<String>> {
        let paths = records(&self.tracked).map(|record| {
            let at = record.iter().position(|&byte| byte == b'\t')?;
            record.get(at + 1..).filter(|path| !path.is_empty())
        });
        paths.map(|path| text(path?)).collect()
    }

    /// The path of each index entry and of each file Git would add, relative to the top.
    fn names(&self) -> Option<Vec<String>> {
        let mut names = self.tracked_names()?;
        for path in records(&self.untracked) {
            names.push(text(path)?);
        }
        Some(names)
    }
}

/// The records of one part, without their NULs.
fn records(part: &[u8]) -> impl Iterator<Item = &[u8]> {
    part.split(|&byte| byte == 0)
        .filter(|record| !record.is_empty())
}

fn text(path: &[u8]) -> Option<String> {
    String::from_utf8(path.to_vec()).ok()
}

/// A listing and the checkout and index it was read from.
struct Kept {
    top: PathBuf,
    index: PathBuf,
    identity: Identity,
    listed: Arc<LsFiles>,
}

/// The listings of this process, one for each checkout and index.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The opens of this process, by the folder each was asked for.
static OPENED: Mutex<Vec<(PathBuf, Repo)>> = Mutex::new(Vec::new());

impl Repo {
    /// The open of `root` that this process made first and that succeeded, for the readers that
    /// need only where the checkout's files are. A check that the checkout did not move under the
    /// run opens it again with [`Repo::open`].
    pub fn open_kept(root: &Path) -> fastgate_diag::Result<Self> {
        let opened = || OPENED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, repo)) = opened().iter().find(|(at, _)| at == root) {
            return Ok(repo.clone());
        }
        let repo = Self::open(root)?;
        opened().push((root.to_owned(), repo.clone()));
        Ok(repo)
    }

    /// The index file Git reads for this checkout.
    pub(super) fn index_file(&self) -> PathBuf {
        self.index
            .clone()
            .unwrap_or_else(|| self.git_dir.join("index"))
    }

    /// What the index file is now: `None` when there is none, which keeps no listing.
    pub fn index_identity(&self) -> Option<Identity> {
        Identity::of_plain_file(&self.index_file())
    }

    /// The listing this process kept for this checkout, while its index is the file it was read
    /// from.
    pub fn kept_listing(&self) -> Option<Arc<LsFiles>> {
        let (index, now) = (self.index_file(), self.index_identity()?);
        let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        let found = kept
            .iter()
            .find(|kept| kept.top == self.top && kept.index == index && kept.identity == now);
        found.map(|kept| Arc::clone(&kept.listed))
    }

    /// Keeps `listed`, which Git read from the index while it was `read_from`, for the readers that
    /// come later in this process. It replaces the listing of an older index. Without
    /// `read_from`, which says that the index changed or was missing meanwhile, nothing is kept.
    /// Every listing enters here, whichever process read it, so one read elsewhere is taken only
    /// while this checkout's index is still the file it was read from.
    pub fn keep_listing(&self, read_from: Option<Identity>, listed: LsFiles) -> Arc<LsFiles> {
        let listed = Arc::new(listed);
        let Some(identity) = read_from else {
            return listed;
        };
        let index = self.index_file();
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|kept| kept.top != self.top || kept.index != index);
        kept.push(Kept {
            top: self.top.clone(),
            index,
            identity,
            listed: Arc::clone(&listed),
        });
        listed
    }

    /// Paths whose contents the change names alone cannot verify for a directory read.
    /// Index links and submodules may supply descendants under another spelling.
    /// Keep untracked names too, including those omitted by ordinary selection.
    pub fn unverified_members(&self) -> Option<Vec<String>> {
        let listed = self.kept_listing()?;
        let mut names = Vec::new();
        for record in records(&listed.tracked) {
            let mode = record.get(2..8)?;
            if mode == b"120000" || mode == b"160000" {
                let tab = record.iter().position(|&byte| byte == b'\t')?;
                if let Some(path) = self.relative(&text(&record[tab + 1..])?) {
                    names.push(format!("{path}/"));
                }
            }
        }
        for raw in records(&listed.untracked) {
            if let Some(path) = self.relative(&text(raw)?) {
                names.push(path.to_owned());
            }
        }
        Some(names)
    }

    /// The kept index entries under the project root, relative to it and sorted, which are the
    /// ones Git would list now. `None` when no listing is kept for the index as it is.
    pub(super) fn kept_tracked(&self) -> Option<Vec<String>> {
        let names = self.kept_listing()?.tracked_names()?;
        Some(self.below_root(names))
    }

    /// The files under the project root that Git tracks or would add, relative to it and sorted,
    /// as this process first listed the checkout. A file that came since is missing, so only a
    /// reader whose answer a later listing checks may take this. Without a kept listing, Git lists
    /// them now.
    pub fn first_candidates(&self) -> fastgate_diag::Result<Vec<String>> {
        match self.kept_listing().and_then(|listed| listed.names()) {
            Some(names) => Ok(self.below_root(names)),
            None => self.file_candidates(),
        }
    }

    /// As [`Repo::first_candidates`], without the tracked files that are gone from disk.
    pub fn first_files(&self) -> fastgate_diag::Result<Vec<String>> {
        self.on_disk(self.first_candidates()?)
    }
}
