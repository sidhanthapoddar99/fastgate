//! Where a checkout is and what Git lists in it, asked once in a process for the readers that take
//! the checkout as the process first found it.
//!
//! A process keeps its first open of each folder that succeeded. Where a checkout's top, Git
//! folder and index are does not change under a run unless the checkout itself is replaced, and the
//! check that it was not opens it again.
//!
//! A listing holds the index entries as `git ls-files -z -v -s` prints them, read with a sparse
//! checkout's adjustment off, and the files and whole folders Git would add, all read from one
//! index by [`LsFiles::read`]. The process keeps the listing of each checkout while the index file
//! is the one it was read from: a commit, a checkout, a merge or a `git add` replaces that file, and
//! the next reader lists again. So the index entries in a kept listing are the ones Git would list
//! now. The files Git would add are not: one that came since the listing, or that an ignore rule
//! let in since, is missing, and one that went or that a rule left out since is still there. So a
//! reader that takes them holds no answer on them alone. A reader that only orders work takes them
//! as they are. The first look at the checkout takes them too, because the look that confirms it
//! lists again, and so does the look after a run. Each of those hands its listing to the readers
//! after it.

use super::Repo;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::fs::own_output;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

mod kept;

pub use kept::{ForLook, Reading, Turn};

/// One listing of a checkout, each part as Git printed it, with paths relative to the top.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LsFiles {
    /// `<tag> <mode> <blob> <stage>\t<path>` and a NUL for each index entry.
    pub tracked: Vec<u8>,
    /// Each file Git would add, and a NUL.
    pub untracked: Vec<u8>,
    /// Each folder that holds no tracked file and that Git would add whole, with its slash and a
    /// NUL, as `--directory` names it. A folder with no file in it is named here alone.
    #[serde(default)]
    pub folders: Vec<u8>,
}

/// The first question of a listing: the index entries and what Git would add, a folder that holds
/// no tracked file as one name. A sparse checkout can clear an entry's skip flag when the file
/// happens to be on disk, so the entries are read with that adjustment off.
const ENTRIES: [&str; 10] = [
    "-c",
    "core.sparseCheckout=false",
    "ls-files",
    "-z",
    "-v",
    "--stage",
    "--cached",
    "--others",
    "--exclude-standard",
    "--directory",
];

impl LsFiles {
    /// Lists a checkout through `read`, which runs Git with the words given against one index.
    /// Git is asked a second time only for the files inside the folders it named whole. Every
    /// listing of a checkout is made here, so each reader sees one shape.
    pub fn read<E>(read: impl Fn(&[&str]) -> Result<Vec<u8>, E>) -> Result<Self, E> {
        let mut listed = Self::default();
        for record in records(&read(&ENTRIES)?) {
            let (part, bytes) = match record.strip_prefix(b"? ") {
                Some(path) if path.ends_with(b"/") => (&mut listed.folders, path),
                Some(path) => (&mut listed.untracked, path),
                None => (&mut listed.tracked, record),
            };
            part.extend_from_slice(bytes);
            part.push(0);
        }
        if !listed.folders.is_empty() {
            listed.untracked = read(&["ls-files", "-z", "--others", "--exclude-standard"])?;
        }
        Ok(listed)
    }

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
    pub fn names(&self) -> Option<Vec<String>> {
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
    /// them now, and the readers after this one take that listing.
    pub fn first_candidates(&self) -> fastgate_diag::Result<Vec<String>> {
        match self.listing()?.names() {
            Some(names) => {
                let own = |path: &&String| !own_output::is_at(&self.top, path);
                Ok(self.below_root(names.iter().filter(own)))
            }
            None => self.file_candidates(),
        }
    }

    /// As [`Self::first_candidates`], for the whole checkout, with paths relative to `self.top`.
    pub fn first_checkout_candidates(&self) -> fastgate_diag::Result<Option<Vec<String>>> {
        let Some(names) = self.listing()?.names() else {
            return Ok(None);
        };
        let own = |path: &String| !own_output::is_at(&self.top, path);
        Ok(Some(names.into_iter().filter(own).collect()))
    }

    /// The files under the project root that Git tracks, relative to it and sorted, from the same
    /// one listing as [`Repo::first_candidates`]. A reader beside another reader of the checkout
    /// takes this, so Git is asked once whichever of them comes first. [`Repo::tracked`] reads the
    /// index alone, which is cheaper where no one else needs the listing.
    pub fn first_tracked(&self) -> fastgate_diag::Result<Vec<String>> {
        match self.listing()?.tracked_names() {
            Some(names) => Ok(self.below_root(names)),
            None => self.tracked(),
        }
    }

    /// The new files under the project root, which Git does not track and would add, relative to it
    /// and sorted, from the same one listing as [`Repo::first_candidates`].
    pub fn first_new(&self) -> fastgate_diag::Result<Vec<String>> {
        let listing = self.listing()?;
        let names = records(&listing.untracked).filter_map(text);
        let names = names.filter(|path| !own_output::is_at(&self.top, path));
        Ok(self.below_root(names))
    }

    /// As [`Repo::first_candidates`], without the tracked files that are gone from disk.
    pub fn first_files(&self) -> fastgate_diag::Result<Vec<String>> {
        self.on_disk(self.first_candidates()?)
    }
}
