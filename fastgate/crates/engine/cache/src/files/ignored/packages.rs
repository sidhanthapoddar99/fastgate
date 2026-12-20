//! What installed packages put in a key, and how the files that say it are read.

use super::Digests;
use super::observed::{Entry, EntryKind, Folder, Record};
use crate::files::Stop;
use crate::files::seen::Look;
use crate::files::stamp::{Stamp, refused, sealed, unreadable};
use fastgate_base::forbidden;
use fastgate_base::fs::{file::is_absent, regular};
use std::path::Path;
use std::time::Instant;
use std::{fs, io};

const LARGEST: usize = 256 << 20;

#[derive(Default)]
pub(super) struct Packages {
    pub(super) content: Digests,
    pub(super) revisions: Digests,
}

impl Packages {
    /// A path that says all it has to say by being there.
    pub(super) fn name(&mut self, path: String) {
        self.content.insert(path, [0; 32]);
    }

    /// Keeps what `say` makes of the file at `path`, which may be a link into a package store.
    /// `None` when no file is there.
    pub(super) fn file<T>(
        &mut self,
        look: &Look,
        path: String,
        say: impl FnOnce(&[u8]) -> Result<(Vec<u8>, T), Stop>,
    ) -> Result<Option<T>, Stop> {
        let Some((bytes, stamp)) = read(look, &path)? else {
            return Ok(None);
        };
        let (text, more) = say(&bytes)?;
        // The change time is left out: an install of another project can link the same file.
        let [device, inode, size, _, written @ ..] = stamp.numbers();
        let revision = [device, inode, size, written[0], written[1]].map(u64::to_le_bytes);
        self.content.insert(path.clone(), sealed(&[&text]));
        self.revisions.insert(path, sealed(&[&revision.concat()]));
        Ok(Some(more))
    }

    /// Keeps the bytes of the file at `path`, if one is there.
    pub(super) fn bytes(&mut self, look: &Look, path: String) -> Result<bool, Stop> {
        let found = self.file(look, path, |bytes| Ok((bytes.to_vec(), ())))?;
        Ok(found.is_some())
    }
}

/// One entry of a folder.
pub(super) struct Name {
    pub(super) name: String,
    pub(super) link: bool,
}

/// The entries of a folder, sorted, or none when it is not there.
pub(super) fn names(look: &Look, path: &str) -> Result<Vec<Name>, Stop> {
    let full = look.root.join(path);
    let shared = look.observed.as_ref();
    let mut names = match shared.and_then(|seen| seen.folder(&full, look.until)) {
        Some(Folder::Absent) => return Ok(Vec::new()),
        Some(Folder::Listed(entries)) => entries.iter().map(Name::of).collect(),
        Some(Folder::TooLarge) | None => on_disk(&full, path)?,
    };
    names.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok(names)
}

impl Name {
    fn of(entry: &Entry) -> Self {
        Self {
            name: entry.name.clone(),
            link: entry.kind == EntryKind::Link,
        }
    }
}

/// The entries of the folder at `full` as the system gives them, read now.
fn on_disk(full: &Path, path: &str) -> Result<Vec<Name>, Stop> {
    let failed = |why: io::Error| unreadable(path, &why);
    let entries = match read_dir(full) {
        Ok(entries) => entries,
        Err(why) if is_absent(&why) => return Ok(Vec::new()),
        Err(why) => return Err(failed(why)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name().into_string();
        names.push(Name {
            name: name.map_err(|_| refused(path, "holds a name that is not UTF-8"))?,
            link: entry.file_type().map_err(failed)?.is_symlink(),
        });
    }
    Ok(names)
}

/// Enumerates the folder at `full` on disk, counted for the run's report.
pub(super) fn read_dir(full: &Path) -> io::Result<fs::ReadDir> {
    fastgate_base::trace::record_ignored_folder_read();
    #[cfg(test)]
    crate::files::tests::read_on_disk(crate::files::tests::OnDisk::Folder, full);
    fs::read_dir(full)
}

fn read(look: &Look, path: &str) -> Result<Record, Stop> {
    if Instant::now() >= look.until {
        return Err(Stop::Late);
    }
    match &look.observed {
        Some(seen) => seen.record(&look.root.join(path), || read_now(look, path)),
        None => read_now(look, path),
    }
}

/// The record at `path` as it is now, and the stamp of the file it leads to.
fn read_now(look: &Look, path: &str) -> Result<Record, Stop> {
    fastgate_base::trace::record_ignored_record_read();
    #[cfg(test)]
    crate::files::tests::read_on_disk(crate::files::tests::OnDisk::Record, &look.root.join(path));
    let failed = |why: &io::Error| unreadable(path, why);
    let real = match fastgate_base::path::canonical(look.root.join(path)) {
        Ok(real) => real,
        Err(why) if is_absent(&why) => return Ok(None),
        Err(why) => return Err(failed(&why)),
    };
    if forbidden(Path::new(path)) || forbidden(&real) {
        return Err(refused(path, "leads to a file that may hold credentials"));
    }
    let Some((_, stamp)) = Stamp::at(&real).map_err(|why| failed(&why))? else {
        return Ok(None);
    };
    match regular::read(&real, LARGEST) {
        Ok(bytes) => Ok(bytes.map(|bytes| (bytes.into(), stamp))),
        Err(regular::Refused::Failed(why)) => Err(failed(&why)),
        Err(regular::Refused::NotRegular(what)) => Err(refused(path, &format!("is {what}"))),
        Err(regular::Refused::TooLong) => Err(refused(path, "is too long")),
    }
}
