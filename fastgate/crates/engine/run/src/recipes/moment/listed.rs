//! The files of the project that Git tracks or would add, as one look at the checkout found them.

use super::super::files;
use fastgate_base::hex;
use fastgate_cache::files::Files as Checkout;
use fastgate_cache::input::InputStamp;
use fastgate_cache::outputs::cache_name;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Each of them that is on disk, from the project's main folder, with the stamp of its content, or
/// `None` where only a look of its own can tell what is there.
pub(super) struct Listed(pub(super) BTreeMap<String, Option<InputStamp>>);

/// A project may not ignore what its tools leave, such as Python's compiled files, so these are
/// left out.
fn is_own(name: &str) -> bool {
    !name.split('/').any(cache_name)
}

impl Listed {
    pub(super) fn of(checkout: &Checkout) -> Self {
        let own = checkout.of_project().filter(|(name, _)| is_own(name));
        Self(own.map(|(name, stamp)| (name.to_owned(), stamp)).collect())
    }

    pub(super) fn stamp(&self, name: &Path) -> Option<&InputStamp> {
        self.0.get(name.to_str()?)?.as_ref()
    }

    /// The digest of all of them. A link that leads to no file counts by its text.
    pub(super) fn whole(&self, root: &Path) -> String {
        let mut hash = Sha256::new();
        for (name, stamp) in &self.0 {
            hash.update(name.as_bytes());
            let of_link = || {
                let to = std::fs::read_link(root.join(name)).unwrap_or_default();
                Sha256::digest(to.as_os_str().as_encoded_bytes()).into()
            };
            hash.update([0, u8::from(stamp.is_some())]);
            hash.update(stamp.as_ref().map_or_else(of_link, |stamp| *stamp.digest()));
        }
        hex::encode(hash.finalize())
    }
}

/// Their names alone.
pub(in crate::recipes) struct Names {
    pub(in crate::recipes) all: Vec<String>,
    pub(in crate::recipes) digest: String,
    /// Those that may lead to a folder. `None` when nobody has looked at the files.
    unsure: Option<BTreeSet<String>>,
}

impl Names {
    /// Those that somebody asked Git for already.
    pub(super) fn known(names: &[String]) -> Self {
        Self::new(names.iter().filter(|name| is_own(name)).cloned(), None)
    }

    pub(super) fn of(listed: &Listed) -> Self {
        let unsure = listed.0.iter().filter(|(_, stamp)| stamp.is_none());
        let unsure = unsure.map(|(name, _)| name.clone()).collect();
        Self::new(listed.0.keys().cloned(), Some(unsure))
    }

    fn new(all: impl Iterator<Item = String>, unsure: Option<BTreeSet<String>>) -> Self {
        let mut hash = Sha256::new();
        let all: Vec<String> = all.collect();
        for name in &all {
            hash.update(name.as_bytes());
            hash.update([0]);
        }
        Self {
            all,
            digest: hex::encode(hash.finalize()),
            unsure,
        }
    }

    /// Whether one of these is `path` or a file below that folder.
    pub(in crate::recipes) fn has_below(&self, path: &str) -> bool {
        self.all.iter().any(|name| files::covers(path, name))
    }

    /// Those of these below `root` that lead to a folder.
    pub(in crate::recipes) fn folders<'n>(
        &'n self,
        root: &Path,
    ) -> impl Iterator<Item = &'n String> {
        let unsure = self.unsure.iter().flatten();
        unsure.filter(|name| root.join(name).is_dir())
    }

    /// Whether a folder is at `name`, one of these below `root`. Git lists a link to a folder, and
    /// a repository in the project, as if it were a file.
    pub(in crate::recipes) fn leads_to_folder(&self, root: &Path, name: &str) -> bool {
        let unsure = self.unsure.as_ref();
        unsure.is_none_or(|unsure| unsure.contains(name)) && root.join(name).is_dir()
    }
}
