//! What else stood in the checkout's folders when a check began. A folder that Git ignores, such as
//! `logs/`, can appear beside a check, and then the folder around it changes too. No tool read
//! what was not there, unless it names a file in it.

use std::collections::{BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// The most entries that are kept. A checkout with more excuses nothing.
const MOST: usize = 20_000;

/// Every entry that Git does not track and that lies in a folder of tracked files, by its path in
/// the checkout.
#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(super) struct Stood(BTreeSet<PathBuf>);

impl Stood {
    /// Lists the folders that hold `tracked`, the files of the checkout at `root`. `None` when one
    /// cannot be listed, or for more entries than this is worth.
    pub(super) fn list(root: &Path, tracked: &[String], threads: usize) -> Option<Self> {
        let mut known: HashSet<&Path> = tracked.iter().map(Path::new).collect();
        let mut folders = HashSet::from([Path::new("")]);
        for file in tracked {
            let above = Path::new(file).ancestors().skip(1);
            for folder in above.take_while(|folder| !folder.as_os_str().is_empty()) {
                if !folders.insert(folder) {
                    break;
                }
            }
        }
        known.extend(&folders);
        known.insert(Path::new(".git"));
        let folders: Vec<_> = folders.into_iter().collect();
        let mut stood = BTreeSet::new();
        for listed in fastgate_base::parallel::ordered(&folders, threads, |folder| {
            others(root, folder, &known)
        }) {
            stood.extend(listed??);
            if stood.len() > MOST {
                return None;
            }
        }
        Some(Self(stood))
    }

    /// Whether `entry`, which is there now, is new in a folder of tracked files. In any other
    /// folder nothing is known.
    pub(super) fn lacks(&self, entry: &Path) -> bool {
        !entry.ancestors().any(|path| self.0.contains(path))
    }

    /// Whether everything that stood in `folder` `stands` there now.
    pub(super) fn all_in(&self, folder: &Path, stands: impl Fn(&Path) -> bool) -> bool {
        let below = self.0.range(folder.to_owned()..);
        below
            .take_while(|path| path.starts_with(folder))
            .filter(|path| path.parent() == Some(folder))
            .all(|path| stands(path))
    }
}

/// The entries of `folder` that `known` does not hold. A tracked folder that is gone holds none.
fn others(root: &Path, folder: &Path, known: &HashSet<&Path>) -> Option<Vec<PathBuf>> {
    let entries = match root.join(folder).read_dir() {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
        entries => entries.ok()?,
    };
    let mut others = Vec::new();
    for entry in entries {
        let path = folder.join(entry.ok()?.file_name());
        // A name that is no text cannot be handed to another process.
        path.as_os_str().to_str()?;
        if !known.contains(path.as_path()) {
            others.push(path);
        }
    }
    Some(others)
}
