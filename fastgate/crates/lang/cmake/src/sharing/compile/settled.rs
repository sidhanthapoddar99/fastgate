//! The race rule: an object is kept only when nothing it rests on changed at or after the moment
//! its compile started. Then the hash taken after the compile is the hash of what the compiler
//! read, and the looks saw what it saw.

use crate::sharing::store::clock::{Identity, Time};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The most links one path may pass through, as the kernel allows.
const MOST_LINKS: usize = 40;

/// The checks of one compile, each place looked at once.
pub(crate) struct Settled {
    moment: Time,
    /// Each place on a way already looked at, with where it leads when it is a link.
    walked: HashMap<PathBuf, Option<PathBuf>>,
    /// Each folder whose entries were already checked. Apart from `walked`, because a way looks
    /// only at links and a listing at the folder's own times.
    listed: HashSet<PathBuf>,
    local: HashMap<u64, bool>,
}

impl Settled {
    pub(crate) fn since(moment: Time) -> Self {
        Self {
            moment,
            walked: HashMap::new(),
            listed: HashSet::new(),
            local: HashMap::new(),
        }
    }

    /// Every link on the way to `path`, `path` itself and every link a link leads through
    /// included, stayed as it was: one that points elsewhere has a newer ctime. A folder's own
    /// times move with every entry made in it, so they would refuse compiles for nothing; the file
    /// at the end answers for itself.
    pub(crate) fn way(&mut self, path: &Path) -> Result<(), String> {
        let mut todo = path.to_owned();
        for _ in 0..MOST_LINKS {
            match self.first_link(&todo)? {
                Some(next) => todo = next,
                None => return Ok(()),
            }
        }
        Err(format!("{} passes through too many links", path.display()))
    }

    /// The way that remains after the first link on `path`, read through it, or `None` when no
    /// part of `path` is a link.
    fn first_link(&mut self, path: &Path) -> Result<Option<PathBuf>, String> {
        let parts: Vec<_> = path.components().collect();
        let mut at = PathBuf::new();
        for (n, part) in parts.iter().enumerate() {
            at.push(part);
            if at.parent().is_none() {
                continue;
            }
            let leads = match self.walked.get(&at) {
                Some(leads) => leads.clone(),
                None => self.look(&at)?,
            };
            if let Some(target) = leads {
                let rest: PathBuf = parts[n + 1..].iter().collect();
                return Ok(Some(target.join(rest)));
            }
        }
        Ok(None)
    }

    /// Where `at` leads when it is a link that stayed as it was, and `None` for anything else.
    fn look(&mut self, at: &Path) -> Result<Option<PathBuf>, String> {
        let meta = fs::symlink_metadata(at).map_err(|why| self.why(at, &why))?;
        let leads = match meta.file_type().is_symlink() {
            false => None,
            true if !Identity::of(&meta).ctime.before(self.moment) => {
                return Err(format!("{} changed while it was compiled", at.display()));
            }
            true => {
                let target = fs::read_link(at).map_err(|why| self.why(at, &why))?;
                Some(at.parent().unwrap_or(at).join(target))
            }
        };
        self.walked.insert(at.to_owned(), leads.clone());
        Ok(leads)
    }

    /// The entries of `folder` and every link on the way to it stayed as they were, or, for a
    /// folder that is not there, those of the nearest folder above it that is. The folder lies on
    /// a local file system.
    pub(crate) fn listing(&mut self, folder: &Path) -> Result<(), String> {
        let mut at = folder;
        while fs::metadata(at).is_err() {
            at = match at.parent() {
                Some(up) if up.as_os_str().is_empty() => Path::new("."),
                Some(up) => up,
                None => return Ok(()),
            };
        }
        if self.listed.insert(at.join("")) {
            // A link to the folder answers too: pointed elsewhere, it lists other entries.
            self.way(at)?;
            self.settled(at)?;
        }
        Ok(())
    }

    /// The file system of `path` is a local one whose times this rule can trust. Another
    /// machine's clock stamps the files of a network share.
    pub(crate) fn local(&mut self, path: &Path, dev: u64) -> Result<(), String> {
        let local = *self
            .local
            .entry(dev)
            .or_insert_with(|| crate::sharing::store::local(path));
        match local {
            true => Ok(()),
            false => Err(format!(
                "{} is on a file system that is not local",
                path.display()
            )),
        }
    }

    pub(crate) fn moment(&self) -> Time {
        self.moment
    }

    fn settled(&mut self, at: &Path) -> Result<(), String> {
        let meta = fs::metadata(at).map_err(|why| self.why(at, &why))?;
        self.local(at, std::os::unix::fs::MetadataExt::dev(&meta))?;
        match Identity::of(&meta).settled(self.moment) {
            true => Ok(()),
            false => Err(format!("{} changed while it was compiled", at.display())),
        }
    }

    fn why(&self, at: &Path, why: &std::io::Error) -> String {
        format!("{}: {why}", at.display())
    }
}

#[cfg(test)]
mod tests;
