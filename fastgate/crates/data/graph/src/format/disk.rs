//! Every touch of the disk goes through here, so that the tests can cut the power between any two
//! of them. No file is mapped into memory: a disk error then is an error and not a signal, and
//! bytes that were checked cannot change afterwards.

use crate::{Answer, Trouble};
use fastgate_base::fs::patient::patient;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) struct Disk {
    file: File,
    path: PathBuf,
}

/// What the tests hear of, before it is done.
#[cfg(test)]
pub(crate) enum Touch<'a> {
    Create(&'a Path),
    Write(&'a Path, u64, &'a [u8]),
    Sync(&'a Path),
    Rename(&'a Path, &'a Path),
    Remove(&'a Path),
    FlushFolder,
}

#[cfg(test)]
use crate::tests::touched;

pub(crate) fn trouble(path: &Path, what: &'static str) -> impl FnOnce(io::Error) -> Trouble {
    let path = path.to_owned();
    move |why| Trouble::Disk { path, what, why }
}

/// How long an open waits for the removal of its file to end. That takes two calls of the process
/// that removes it, which on a busy machine may have to wait for its turn between them.
const GOING_FOR: Duration = Duration::from_secs(2);

/// Windows denies access to a file while another process removes it, as a fold does with the files
/// of older ones. A moment later the file is gone, and that is no trouble. The other systems deny
/// only what this user may not open.
fn may_be_going(why: &io::Error) -> bool {
    cfg!(any(windows, test)) && why.kind() == io::ErrorKind::PermissionDenied
}

impl Disk {
    /// The file at `path`, or `None` when there is none.
    pub(crate) fn open(path: &Path) -> Answer<Option<Self>> {
        #[cfg(test)]
        crate::tests::reading();
        let open = || {
            #[cfg(test)]
            crate::tests::opening()?;
            File::options().read(true).write(true).open(path)
        };
        match patient(GOING_FOR, may_be_going, open) {
            Ok(file) => Ok(Some(Self {
                file,
                path: path.to_owned(),
            })),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
            // While this log or pack is inaccessible the graph cannot record a failure.
            // Put it aside under the graph locks before an older green can answer again.
            Err(why) if why.kind() == io::ErrorKind::PermissionDenied => Err(Trouble::Spoiled {
                path: path.to_owned(),
                what: "access was denied",
            }),
            Err(why) => Err(trouble(path, "opened")(why)),
        }
    }

    /// An empty file at `path`, in place of one that was left there.
    pub(crate) fn create(path: &Path) -> Answer<Self> {
        remove(path)?;
        #[cfg(test)]
        touched(&Touch::Create(path)).map_err(trouble(path, "created"))?;
        let mut options = File::options();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(path).map_err(trouble(path, "created"))?;
        let path = path.to_owned();
        Ok(Self { file, path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn spoiled(&self, what: &'static str) -> Trouble {
        let path = self.path.clone();
        Trouble::Spoiled { path, what }
    }

    pub(crate) fn len(&self) -> Answer<u64> {
        let meta = self.file.metadata();
        Ok(meta.map_err(trouble(&self.path, "read"))?.len())
    }

    /// The bytes from `at`: `len` of them, or fewer when the file ends.
    pub(crate) fn read(&self, at: u64, len: usize) -> Answer<Vec<u8>> {
        #[cfg(test)]
        crate::tests::reading();
        let mut bytes = vec![0; len];
        let mut done = 0;
        while done < len {
            match read_at(&self.file, &mut bytes[done..], at + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
                Err(why) => return Err(trouble(&self.path, "read")(why)),
            }
        }
        bytes.truncate(done);
        Ok(bytes)
    }

    /// The bytes when they are in memory. When they are not, the disk is asked for them and the
    /// caller goes on, so that it has many places read at once.
    pub(crate) fn read_or_ask(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        #[cfg(test)]
        crate::tests::reading();
        let mut bytes = vec![0; len];
        if read_from_memory(&self.file, &mut bytes, at) {
            return Some(bytes);
        }
        ask(&self.file, at, len);
        None
    }

    pub(crate) fn write(&self, at: u64, bytes: &[u8]) -> Answer<()> {
        #[cfg(test)]
        touched(&Touch::Write(&self.path, at, bytes)).map_err(trouble(&self.path, "written"))?;
        write_at(&self.file, bytes, at).map_err(trouble(&self.path, "written"))
    }

    /// Returns when the bytes would survive a power cut. On a Mac Rust has the drive itself write them
    /// down, here as for `sync_all`.
    pub(crate) fn sync(&self) -> Answer<()> {
        #[cfg(test)]
        touched(&Touch::Sync(&self.path)).map_err(trouble(&self.path, "synced"))?;
        self.file.sync_data().map_err(trouble(&self.path, "synced"))
    }
}

/// The paths in `folder`.
pub(crate) fn list(folder: &Path) -> Answer<Vec<PathBuf>> {
    #[cfg(test)]
    crate::tests::reading();
    let list = std::fs::read_dir(folder).map_err(trouble(folder, "listed"))?;
    list.map(|entry| {
        entry
            .map(|entry| entry.path())
            .map_err(trouble(folder, "listed"))
    })
    .collect()
}

/// Whether there is something at `path`.
pub(crate) fn exists(path: &Path) -> bool {
    #[cfg(test)]
    crate::tests::reading();
    path.exists()
}

pub(crate) fn rename(from: &Path, to: &Path) -> Answer<()> {
    #[cfg(test)]
    touched(&Touch::Rename(from, to)).map_err(trouble(to, "renamed"))?;
    std::fs::rename(from, to).map_err(trouble(to, "renamed"))
}

/// Removes a file that may be gone already.
pub(crate) fn remove(path: &Path) -> Answer<()> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(test)]
    touched(&Touch::Remove(path)).map_err(trouble(path, "removed"))?;
    match std::fs::remove_file(path) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => Err(trouble(path, "removed")(why)),
        _ => Ok(()),
    }
}

/// Returns when the names in `folder` would survive a power cut.
pub(crate) fn flush_folder(folder: &Path) -> Answer<()> {
    #[cfg(test)]
    touched(&Touch::FlushFolder).map_err(trouble(folder, "synced"))?;
    fastgate_base::fs::atomic::flush_dir(folder).map_err(trouble(folder, "synced"))
}

#[cfg(unix)]
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, bytes, at)
}

#[cfg(windows)]
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, bytes, at)
}

#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, at)
}

#[cfg(windows)]
fn write_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(file, bytes, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[n..];
        at += n as u64;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_from_memory(file: &File, bytes: &mut [u8], at: u64) -> bool {
    use rustix::io::{ReadWriteFlags, preadv2};
    let len = bytes.len();
    let mut into = [io::IoSliceMut::new(bytes)];
    preadv2(file, &mut into, at, ReadWriteFlags::NOWAIT) == Ok(len)
}

#[cfg(target_os = "linux")]
fn ask(file: &File, at: u64, len: usize) {
    let len = std::num::NonZeroU64::new(len as u64);
    // Only a hint: the read that follows waits as long as it must.
    let _ = rustix::fs::fadvise(file, at, len, rustix::fs::Advice::WillNeed);
}

#[cfg(not(target_os = "linux"))]
fn read_from_memory(file: &File, bytes: &mut [u8], at: u64) -> bool {
    read_at(file, bytes, at).is_ok_and(|n| n == bytes.len())
}

#[cfg(not(target_os = "linux"))]
fn ask(_: &File, _: u64, _: usize) {}
