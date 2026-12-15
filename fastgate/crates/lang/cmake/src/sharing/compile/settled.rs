//! The race rule: an object is kept only when nothing it rests on changed at or after the moment
//! its compile started. Then the hash taken after the compile is the hash of what the compiler
//! read, and the looks saw what it saw.

use crate::sharing::store::clock::{Identity, Time};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The checks of one compile, each place looked at once.
pub(crate) struct Settled {
    moment: Time,
    walked: HashSet<PathBuf>,
    local: HashMap<u64, bool>,
}

impl Settled {
    pub(crate) fn since(moment: Time) -> Self {
        Self {
            moment,
            walked: HashSet::new(),
            local: HashMap::new(),
        }
    }

    /// Every link on the way to `path` stayed as it was: one that points elsewhere has a newer
    /// ctime. A folder's own times move with every entry made in it, so they would refuse
    /// compiles for nothing; the file at the end answers for itself.
    pub(crate) fn way(&mut self, path: &Path) -> Result<(), String> {
        let mut at = PathBuf::new();
        let parts: Vec<_> = path.components().collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            at.push(part);
            if at.parent().is_none() || !self.walked.insert(at.clone()) {
                continue;
            }
            let meta = fs::symlink_metadata(&at).map_err(|why| self.why(&at, &why))?;
            let changed = !Identity::of(&meta).ctime.before(self.moment);
            if meta.file_type().is_symlink() && changed {
                return Err(format!("{} changed while it was compiled", at.display()));
            }
        }
        Ok(())
    }

    /// The entries of `folder` stayed as they were, or, for a folder that is not there, those of the
    /// nearest folder above it that is.
    pub(crate) fn listing(&mut self, folder: &Path) -> Result<(), String> {
        let mut at = folder;
        while fs::metadata(at).is_err() {
            at = match at.parent() {
                Some(up) if up.as_os_str().is_empty() => Path::new("."),
                Some(up) => up,
                None => return Ok(()),
            };
        }
        if self.walked.insert(at.join("")) {
            self.settled(at)?;
        }
        Ok(())
    }

    /// The file system of `path` is a local one whose times this rule can trust. Another
    /// machine's clock stamps the files of a network share.
    pub(crate) fn local(&mut self, path: &Path, dev: u64) -> Result<(), String> {
        let local = *self.local.entry(dev).or_insert_with(|| is_local(path));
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

    fn settled(&self, at: &Path) -> Result<(), String> {
        let meta = fs::metadata(at).map_err(|why| self.why(at, &why))?;
        match Identity::of(&meta).settled(self.moment) {
            true => Ok(()),
            false => Err(format!("{} changed while it was compiled", at.display())),
        }
    }

    fn why(&self, at: &Path, why: &std::io::Error) -> String {
        format!("{}: {why}", at.display())
    }
}

#[cfg(target_os = "linux")]
fn is_local(path: &Path) -> bool {
    const LOCAL: [i128; 8] = [
        0xEF53,      // ext2, ext3, ext4
        0x9123_683E, // btrfs
        0x5846_5342, // xfs
        0x0102_1994, // tmpfs
        0x794C_7630, // overlayfs
        0x2FC1_2FC1, // zfs
        0xF2F5_2010, // f2fs
        0xCA45_1A4E, // bcachefs
    ];
    let kind = rustix::fs::statfs(path).map(|fs| i128::from(fs.f_type));
    kind.is_ok_and(|kind| LOCAL.contains(&kind))
}

#[cfg(target_os = "macos")]
fn is_local(path: &Path) -> bool {
    let Ok(fs) = rustix::fs::statfs(path) else {
        return false;
    };
    let name: Vec<u8> = fs
        .f_fstypename
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    matches!(&name[..], b"apfs" | b"hfs")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_local(_: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests;
