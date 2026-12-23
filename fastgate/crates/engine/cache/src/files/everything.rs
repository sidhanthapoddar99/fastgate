//! What a command could read of a checkout beside its listed files, for a unit whose inputs nobody
//! named: every file that Git ignores, and Git's own state.

pub(crate) mod git;

use super::ignored::Entries;
use super::stamp::Stamp;
use super::{Files, Stop};
use crate::Unkeyable;
use crate::key::feed;
use fastgate_base::fs::file::shut;
use sha2::{Digest, Sha256};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// How many folders are read at once.
const THREADS: usize = 8;

/// A folder that fastgate keeps its own state in, or a file of it, begins with this.
const OWN: &str = ".fastgate-";

/// One folder read: the digest of what it holds, and the folders in it.
type Read = Result<([u8; 32], Vec<PathBuf>), Stop>;

impl Files {
    /// The digest of every file that Git ignores, by its name and what the disk says of it: none
    /// is opened. Only what `.fastignore` leaves out does not count. A build folder does, because a
    /// command can start a program in it.
    pub(crate) fn every_ignored(
        &self,
        entries: &Entries,
        until: Instant,
    ) -> Result<[u8; 32], Unkeyable> {
        let _timer = fastgate_base::trace::span("cache_every_ignored");
        let mut hash = Sha256::new();
        let mut folders = Vec::new();
        for (path, _) in entries.iter() {
            let path = PathBuf::from(path);
            self.entry(&path, &mut hash, &mut folders)?;
        }
        // One level after another, so that the folders of a level can be read side by side.
        while !folders.is_empty() {
            let read = |folder: &PathBuf| self.folder(folder, until);
            let level = fastgate_base::parallel::ordered(&folders, THREADS, read);
            let mut below = Vec::new();
            for (folder, read) in folders.iter().zip(level) {
                let lost = || Stop::Refused("a look at an ignored folder panicked".into());
                let (digest, inside) = read.ok_or_else(lost)??;
                feed(&mut hash, folder.as_os_str().as_encoded_bytes(), &digest);
                below.extend(inside);
            }
            folders = below;
        }
        Ok(hash.finalize().into())
    }

    fn folder(&self, folder: &Path, until: Instant) -> Read {
        if Instant::now() >= until {
            return Err(Stop::Late);
        }
        let mut names = Vec::new();
        let full = self.root.join(folder);
        match fs::read_dir(&full) {
            Ok(entries) => {
                for entry in entries {
                    names.push(entry.map_err(|why| unread(&why))?.file_name());
                }
            }
            // It went away since its own folder was read, which the later look finds.
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            // No command of this user reads what lies in it. Its mode counts with its own entry.
            Err(why) if shut(&full, &why) => {}
            Err(why) => return Err(unread(&why)),
        }
        names.sort_unstable();
        let (mut hash, mut inside) = (Sha256::new(), Vec::new());
        for name in names {
            self.entry(&folder.join(name), &mut hash, &mut inside)?;
        }
        Ok((hash.finalize().into(), inside))
    }

    /// Adds the entry at `path` to `hash`, and to `folders` when it is a folder.
    fn entry(
        &self,
        path: &Path,
        hash: &mut Sha256,
        folders: &mut Vec<PathBuf>,
    ) -> Result<(), Stop> {
        let own = path.file_name().and_then(|name| name.to_str());
        if own.is_some_and(|name| name.starts_with(OWN)) {
            return Ok(());
        }
        let full = self.root.join(path);
        let Some((meta, stamp)) = Stamp::at(&full).map_err(|why| unread(&why))? else {
            return Ok(());
        };
        if self.exclusions().skips(path, meta.is_dir()) {
            return Ok(());
        }
        feed(hash, b"entry", path.as_os_str().as_encoded_bytes());
        if meta.is_dir() {
            // Its times move with each name in it, and those count by themselves.
            feed(hash, b"folder", &stamp.mode.to_le_bytes());
            folders.push(path.to_owned());
            return Ok(());
        }
        if meta.is_symlink() {
            let leads = fs::read_link(&full).map_err(|why| unread(&why))?;
            feed(hash, b"link", leads.as_os_str().as_encoded_bytes());
            // A read through the link gets the file it leads to, which can lie outside the
            // checkout. The stamp of a folder moves with each name in it, so it says too much.
            let behind = Stamp::behind(&full).map_err(|why| unread(&why))?;
            if let Some((meta, stamp)) = behind.filter(|(meta, _)| meta.is_file()) {
                stamped(hash, &meta, &stamp);
            }
        }
        stamped(hash, &meta, &stamp);
        Ok(())
    }
}

/// Adds the kind of an entry and its stamp.
fn stamped(hash: &mut Sha256, meta: &Metadata, stamp: &Stamp) {
    let kind: &[u8] = if meta.is_file() { b"file" } else { b"other" };
    let numbers = stamp.numbers().into_iter().flat_map(u64::to_le_bytes);
    feed(hash, kind, &numbers.collect::<Vec<_>>());
}

fn unread(why: &io::Error) -> Stop {
    Stop::Refused(format!(
        "an ignored file or folder could not be read ({why})"
    ))
}

/// What says that this program is the same one: a new build is another file.
pub(crate) fn program() -> Option<[u8; 32]> {
    Stamp::revision(&std::env::current_exe().ok()?)
}
