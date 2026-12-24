//! What stood in the checkout's folders when a check began. A folder that Git ignores, such as
//! `logs/`, can appear beside a check, and then the folder around it changes too.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// The most entries that are kept. A checkout with more excuses nothing.
const MOST: usize = 20_000;

/// The folders that hold a file that Git tracks, by their path in the checkout.
#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(super) struct Stood {
    /// How many entries each of them had, `.git` aside.
    counts: BTreeMap<PathBuf, usize>,
    /// Their entries that Git does not track.
    others: BTreeSet<PathBuf>,
}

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
        let folders: Vec<_> = folders.into_iter().collect();
        let listed = fastgate_base::parallel::ordered(&folders, threads, |folder| {
            entries(root, folder, &known)
        });
        let mut stood = Self::default();
        for (folder, listed) in folders.iter().zip(listed) {
            let (count, others) = listed??;
            stood.counts.insert((*folder).to_owned(), count);
            stood.others.extend(others);
            if stood.others.len() > MOST {
                return None;
            }
        }
        Some(stood)
    }

    /// Whether `entry`, which is there now, is new in a folder of tracked files. In any other
    /// folder nothing is known.
    pub(super) fn lacks(&self, entry: &Path) -> bool {
        let known = |folder| self.counts.contains_key(folder);
        entry.parent().is_some_and(known) && !known(entry) && !self.others.contains(entry)
    }

    /// Whether `folder` holds what it held, and `new` entries more. It has `now` entries, and
    /// `stands` says whether one of them is there. A tracked one that went away changes the number.
    pub(super) fn grew_by(
        &self,
        folder: &Path,
        (new, now): (usize, usize),
        stands: impl Fn(&Path) -> bool,
    ) -> bool {
        let below = self.others.range(folder.to_owned()..);
        let mut others = below
            .take_while(|path| path.starts_with(folder))
            .filter(|path| path.parent() == Some(folder));
        self.counts.get(folder) == now.checked_sub(new).as_ref() && others.all(|path| stands(path))
    }
}

/// How many entries `folder` has, and those that `known` does not hold. A tracked folder that is
/// gone has none.
fn entries(root: &Path, folder: &Path, known: &HashSet<&Path>) -> Option<(usize, Vec<PathBuf>)> {
    let entries = match root.join(folder).read_dir() {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Some((0, Vec::new())),
        entries => entries.ok()?,
    };
    let (mut count, mut others) = (0, Vec::new());
    for entry in entries {
        let name = entry.ok()?.file_name();
        if name == ".git" {
            continue;
        }
        count += 1;
        let path = folder.join(name);
        // A name that is no text cannot be handed to another process.
        path.as_os_str().to_str()?;
        if !known.contains(path.as_path()) {
            others.push(path);
        }
    }
    Some((count, others))
}
