//! What the follower asks of a checkout. A run has read all of its files, and a selection only
//! knows the names that Git gave it already.

use super::source::LARGEST;
use fastgate_base::fs::regular;
use fastgate_cache::files::{Files, Kind};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Paths are relative to `root`.
pub(in crate::verdict_cache) trait Checkout: Send + Sync {
    fn root(&self) -> &Path;
    /// Whether Git lists a file or a link there that is still on disk.
    fn lists(&self, path: &Path) -> bool;
    fn executable(&self, path: &Path) -> bool;
    fn holds_folder(&self, path: &Path) -> bool;
    /// The whole path of each file that Git lists in the folder at `path`.
    fn under(&self, path: &Path) -> Vec<PathBuf>;
    /// The digest of a file's content, or `None` when nobody may read it.
    fn digest(&self, path: &Path) -> Option<[u8; 32]>;
    /// Whether this look left the file out, so that only a wider one can read it.
    fn omits(&self, path: &Path) -> bool;
    fn paths(&self) -> Box<dyn Iterator<Item = &Path> + '_>;
}

impl Checkout for Files {
    fn root(&self) -> &Path {
        self.root()
    }

    fn lists(&self, path: &Path) -> bool {
        match self.file(path) {
            Some(file) => matches!(file.kind, Kind::File | Kind::Link),
            None => self.lists(path) && !fastgate_base::forbidden(path),
        }
    }

    fn executable(&self, path: &Path) -> bool {
        self.file(path).is_some_and(|file| file.executable)
    }

    fn holds_folder(&self, path: &Path) -> bool {
        self.holds_folder(path)
    }

    fn under(&self, path: &Path) -> Vec<PathBuf> {
        self.under(&self.root().join(path))
    }

    fn digest(&self, path: &Path) -> Option<[u8; 32]> {
        Some(self.file(path)?.digest)
    }

    fn omits(&self, path: &Path) -> bool {
        self.is_scoped() && self.file(path).is_none()
    }

    fn paths(&self) -> Box<dyn Iterator<Item = &Path> + '_> {
        Box::new(self.paths())
    }
}

/// The names of a checkout's files, of which only the scripts are read.
pub(in crate::verdict_cache) struct Names {
    root: PathBuf,
    /// Sorted.
    all: Vec<String>,
    /// O(1) lookup for exact file paths.
    files: HashSet<String>,
    /// O(1) lookup for every ancestor folder of a file in `all`.
    folders: HashSet<String>,
    /// Cached `symlink_metadata().is_ok_and(|m| !m.is_dir())` for paths present in `files`.
    non_dirs: Mutex<HashMap<PathBuf, bool>>,
    digests: Mutex<BTreeMap<PathBuf, Option<[u8; 32]>>>,
}

impl Names {
    pub(in crate::verdict_cache) fn new(root: PathBuf, mut all: Vec<String>) -> Self {
        all.sort_unstable();
        all.dedup();
        let mut files = HashSet::with_capacity(all.len());
        let mut folders = HashSet::new();
        for name in &all {
            files.insert(name.clone());
            let mut prefix = name.as_str();
            while let Some((dir, _)) = prefix.rsplit_once('/') {
                if !folders.insert(dir.to_owned()) {
                    break;
                }
                prefix = dir;
            }
        }
        Self {
            root,
            all,
            files,
            folders,
            non_dirs: Mutex::default(),
            digests: Mutex::default(),
        }
    }

    pub(in crate::verdict_cache) fn all(&self) -> &[String] {
        &self.all
    }

    fn holds(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    fn below(&self, folder: &Path) -> &[String] {
        let Some(folder) = fastgate_base::path::slashes(folder) else {
            return &[];
        };
        let folder = format!("{folder}/");
        let from = self.all.partition_point(|name| *name < folder);
        let count = self.all[from..].partition_point(|name| name.starts_with(&folder));
        &self.all[from..from + count]
    }
}

fn borrow_slashes(path: &Path) -> Option<Cow<'_, str>> {
    if let Some(s) = path.to_str()
        && !s.contains('\\')
        && !s.starts_with("./")
        && !s.contains("//")
        && !s.ends_with('/')
    {
        return Some(Cow::Borrowed(s));
    }
    fastgate_base::path::slashes(path).map(Cow::Owned)
}

/// A look that others hold too.
impl Checkout for Arc<Files> {
    fn root(&self) -> &Path {
        Checkout::root(&**self)
    }

    fn lists(&self, path: &Path) -> bool {
        Checkout::lists(&**self, path)
    }

    fn executable(&self, path: &Path) -> bool {
        Checkout::executable(&**self, path)
    }

    fn holds_folder(&self, path: &Path) -> bool {
        Checkout::holds_folder(&**self, path)
    }

    fn under(&self, path: &Path) -> Vec<PathBuf> {
        Checkout::under(&**self, path)
    }

    fn digest(&self, path: &Path) -> Option<[u8; 32]> {
        Checkout::digest(&**self, path)
    }

    fn omits(&self, path: &Path) -> bool {
        Checkout::omits(&**self, path)
    }

    fn paths(&self) -> Box<dyn Iterator<Item = &Path> + '_> {
        Checkout::paths(&**self)
    }
}

impl Checkout for Names {
    fn root(&self) -> &Path {
        &self.root
    }

    fn lists(&self, path: &Path) -> bool {
        let Some(name) = borrow_slashes(path) else {
            return false;
        };
        if !self.holds(&name) || fastgate_base::forbidden(path) {
            return false;
        }
        let mut cache = self.non_dirs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&ok) = cache.get(path) {
            return ok;
        }
        let ok = self
            .root
            .join(path)
            .symlink_metadata()
            .is_ok_and(|meta| !meta.is_dir());
        cache.insert(path.to_owned(), ok);
        ok
    }

    fn executable(&self, path: &Path) -> bool {
        fastgate_base::executable::is_executable(&self.root.join(path))
    }

    fn holds_folder(&self, path: &Path) -> bool {
        borrow_slashes(path).is_some_and(|name| self.folders.contains(name.as_ref()))
    }

    fn under(&self, path: &Path) -> Vec<PathBuf> {
        let names = self.below(path).iter();
        names.map(|name| self.root.join(name)).collect()
    }

    fn digest(&self, path: &Path) -> Option<[u8; 32]> {
        let mut digests = self.digests.lock().unwrap_or_else(PoisonError::into_inner);
        *digests.entry(path.to_owned()).or_insert_with(|| {
            let bytes = regular::read(&self.root.join(path), LARGEST).ok()??;
            Some(Sha256::digest(bytes).into())
        })
    }

    fn omits(&self, _: &Path) -> bool {
        false
    }

    fn paths(&self) -> Box<dyn Iterator<Item = &Path> + '_> {
        Box::new(self.all.iter().map(Path::new))
    }
}
