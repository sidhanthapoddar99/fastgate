//! What each target's last stored pass in a checkout counts that Git never lists, so that a
//! selection by Git's changes can still find an edit to it. A record only adds protection: a
//! missing, unreadable or stale one leaves the pass to the committed contract, and never supplies
//! or refuses a pass.

use crate::ordinary::{Results, read, write_ordinary};
use fastgate_base::fs::flock;
use fastgate_base::fs::inspect::Identity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The record's name in the checkout's store. A new shape takes a new name, so a record of an old
/// shape is a missing one.
const NAME: &str = "ignored inputs of the passes v2";

/// What one target's last stored pass counts that Git never lists. Paths are relative to the
/// checkout's top.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Learned {
    /// Ignored files a test opened, which the pass checks by content, with their revisions when
    /// the pass was stored. A later fresh run counts them as inputs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub opened: BTreeMap<String, Identity>,
    /// Ignored files the config names, which the key counts, with their revisions then.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub named: BTreeMap<String, Identity>,
    /// Folders and files in the checkout behind a link, whose listed files the pass counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destinations: Vec<String>,
    /// Whether the pass counts every listed file in the target's reach, whatever its boundary's
    /// filters leave out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reach: bool,
    /// The content of each file in `opened` and `named` at its recorded revision, by path, as a
    /// hex SHA-256. A file with none here is told by its revision alone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contents: BTreeMap<String, String>,
}

impl Learned {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The recorded files whose revision is not the one the pass recorded, each looked at once,
    /// below `top`. A file that is gone or unreadable still selects its target but supplies no name.
    /// One whose change time alone moved, as another checkout's install that links the same file
    /// moves it, is read and counts as moved only when its content is not the recorded one.
    pub fn moved<'a>(&'a self, top: &'a Path) -> impl Iterator<Item = Option<&'a str>> + 'a {
        let files = self.opened.iter().chain(&self.named);
        files.filter_map(move |(path, was)| {
            let now = revision(top, path);
            let linked =
                |now: &Identity| now.moved_only_in_change_time(was) && self.holds(top, path, now);
            let same = now.as_ref().is_some_and(|now| now == was || linked(now));
            (!same).then(|| now.map(|_| path.as_str()))
        })
    }

    /// For a command that may write the record: the first recorded file whose content may have
    /// changed, as [`Self::moved`] names it, except that each moved file is read, and one that still
    /// holds the recorded content is passed over. With it, this record holding the revision now of
    /// each file passed over, when there was one. Saved, it lets the next look read none of them.
    /// The look stops at the first changed file, because that one already selects the target.
    pub fn settle<'a>(&'a self, top: &Path) -> (Option<Option<&'a str>>, Option<Self>) {
        let mut fresh = self.clone();
        let mut settled = false;
        let changed = 'look: {
            let maps = [
                (&self.opened, &mut fresh.opened),
                (&self.named, &mut fresh.named),
            ];
            for (was, now_map) in maps {
                for (path, was) in was {
                    match revision(top, path) {
                        Some(now) if now == *was => {}
                        Some(now) if self.holds(top, path, &now) => {
                            now_map.insert(path.clone(), now);
                            settled = true;
                        }
                        now => break 'look Some(now.map(|_| path.as_str())),
                    }
                }
            }
            None
        };
        (changed, settled.then_some(fresh))
    }

    /// This record with the content of each recorded file, taken from `had` where the file's
    /// revision there is the same, else read once now.
    pub fn with_contents(mut self, top: &Path, had: &Self) -> Self {
        let files = self.opened.iter().chain(&self.named);
        self.contents = files
            .filter_map(|(path, at)| {
                let same = had.opened.get(path).or(had.named.get(path)) == Some(at);
                let kept = had.contents.get(path).filter(|_| same).cloned();
                Some((path.clone(), kept.or_else(|| content(top, path, at))?))
            })
            .collect();
        self
    }

    /// Whether the file at `path`, at revision `now`, holds the recorded content.
    fn holds(&self, top: &Path, path: &str, now: &Identity) -> bool {
        let kept = self.contents.get(path);
        kept.is_some_and(|kept| content(top, path, now).as_ref() == Some(kept))
    }

    /// The first changed path, relative to the checkout's top, that lies in a folder the pass
    /// counts through a link.
    pub fn behind_link<'a>(&self, changed: &'a [String]) -> Option<&'a str> {
        let under = |path: &&String| {
            let path = Path::new(path.as_str());
            self.destinations
                .iter()
                .any(|folder| path.starts_with(folder))
        };
        changed.iter().find(under).map(String::as_str)
    }
}

/// The revision of the regular file at `path` below `top`, or `None` when it is gone or is no
/// regular file.
pub fn revision(top: &Path, path: &str) -> Option<Identity> {
    fastgate_base::fs::inspect::identity(top, Path::new(path))
        .ok()
        .flatten()
}

/// The content of the regular file at `path` below `top`, as a hex SHA-256, read only while it is
/// the file at revision `at`; `None` when it is another file or changed while it was read.
pub fn content(top: &Path, path: &str, at: &Identity) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(top.join(path)).ok()?;
    let same = |file: &std::fs::File| Identity::from_file(file).ok().as_ref() == Some(at);
    if !same(&file) {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match std::io::Read::read(&mut file, &mut chunk).ok()? {
            0 => break,
            read => hasher.update(&chunk[..read]),
        }
    }
    same(&file).then(|| fastgate_base::hex::encode(hasher.finalize()))
}

/// Every target's record in one checkout.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Records {
    targets: BTreeMap<String, Learned>,
}

impl Records {
    pub fn get(&self, target: &str) -> Option<&Learned> {
        self.targets.get(target)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Learned)> {
        self.targets
            .iter()
            .map(|(name, learned)| (name.as_str(), learned))
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }
}

impl Results {
    /// The records of the checkout at `root`: one file read, or none when there is no record.
    pub fn learned(&self, root: &Path) -> Records {
        read(&self.learned_path(root)).unwrap_or_default()
    }

    /// Replaces the record of `target` with `learned`, as a stored pass leaves it. An empty one
    /// removes the record. Runs of the checkout that store at once take turns, so none loses
    /// another's record; one that cannot take its turn keeps no record.
    pub fn keep_learned(&self, root: &Path, target: &str, learned: Learned) {
        let path = self.learned_path(root);
        let Ok(file) = flock::open_lock_file(&path.with_extension("lock")) else {
            return;
        };
        let Ok(_turn) = flock::FileLock::exclusive(file) else {
            return;
        };
        let mut records: Records = read(&path).unwrap_or_default();
        let before = match learned.is_empty() {
            true => records.targets.remove(target),
            false => records.targets.insert(target.to_owned(), learned.clone()),
        };
        if before.unwrap_or_default() == learned {
            return;
        }
        // Without the record a later selection rests on the committed contract.
        let _ = match records.targets.is_empty() {
            true => std::fs::remove_file(&path),
            false => serde_json::to_vec(&records)
                .map_err(std::io::Error::other)
                .and_then(|bytes| write_ordinary(&path, &bytes)),
        };
    }

    fn learned_path(&self, root: &Path) -> PathBuf {
        self.memo_path(root, NAME)
    }
}

#[cfg(test)]
mod tests;
