//! What installed packages put in a key, and how the files that say it are read.

use super::Digests;
use super::observed::{EntryKind, Folder, Found, Record, read_dir};
use crate::files::Stop;
use crate::files::seen::Look;
use crate::files::stamp::{Stamp, refused, sealed, unreadable};
use fastgate_base::forbidden;
use fastgate_base::fs::{file::is_absent, regular};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

const LARGEST: usize = 256 << 20;

#[derive(Default)]
pub(super) struct Packages {
    pub(super) content: Digests,
    pub(super) revisions: Digests,
    /// The Python packages that are used where they lie in the checkout, by name and folder.
    pub(super) members: Vec<(String, PathBuf)>,
    /// The folders of the checkout that an environment looks for modules in.
    pub(super) led: Vec<PathBuf>,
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
        self.content.insert(path.clone(), sealed(&[&text]));
        self.revisions.insert(path, revision(&stamp));
        Ok(Some(more))
    }

    /// Keeps the bytes of the file at `path`, if one is there.
    pub(super) fn bytes(&mut self, look: &Look, path: String) -> Result<bool, Stop> {
        let found = self.file(look, path, |bytes| Ok((bytes.to_vec(), ())))?;
        Ok(found.is_some())
    }
}

/// What says that a file at `stamp` is the one that was read. The change time is left out: an
/// install of another project can link the same file.
pub(super) fn revision(stamp: &Stamp) -> [u8; 32] {
    let numbers = stamp.installed(false).map(u64::to_le_bytes);
    sealed(&[&numbers.concat()])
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
        Some(Folder::TooLarge) | None => on_disk(&full, path, look.until)?,
    };
    names.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    Ok(names)
}

impl Name {
    fn of(entry: &Found) -> Self {
        Self {
            name: entry.name.clone(),
            link: entry.kind == EntryKind::Link,
        }
    }
}

/// The entries of the folder at `full` as the system gives them, read now and by `until`.
fn on_disk(full: &Path, path: &str, until: Instant) -> Result<Vec<Name>, Stop> {
    let late = || Instant::now() >= until;
    if late() {
        return Err(Stop::Late);
    }
    let failed = |why: io::Error| unreadable(path, &why);
    let entries = match read_dir(full) {
        Ok(entries) => entries,
        Err(why) if is_absent(&why) => return Ok(Vec::new()),
        Err(why) => return Err(failed(why)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if late() {
            return Err(Stop::Late);
        }
        let name = entry.file_name().into_string();
        names.push(Name {
            name: name.map_err(|_| refused(path, "holds a name that is not UTF-8"))?,
            link: entry.file_type().map_err(failed)?.is_symlink(),
        });
    }
    Ok(names)
}

pub(super) fn read(look: &Look, path: &str) -> Result<Record, Stop> {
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
