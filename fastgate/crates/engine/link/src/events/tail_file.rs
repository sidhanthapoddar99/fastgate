//! The portable link's events: one append-only file per worker, in a fresh folder that only this
//! account can enter and that the coordinator removes when the tail ends. The worker opens the
//! file it was given and never creates one, so a missing file fails the open and is never made
//! in a place the coordinator does not own.

use super::Endpoint;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

const FILE: &str = "events";

pub(super) struct Tail {
    file: File,
    // Removed on drop, with the event file in it.
    _folder: tempfile::TempDir,
}

impl Tail {
    pub(super) fn create() -> io::Result<(Tail, Endpoint)> {
        let folder = private_folder()?;
        let events = folder.path().join(FILE);
        create(&events)?;
        let file = File::open(&events)?;
        Ok((
            Tail {
                file,
                _folder: folder,
            },
            Endpoint::File { events },
        ))
    }

    /// Appends what the worker wrote since the last poll, up to `limit` bytes. True once a read
    /// failed; the end of the stream is the empty line the worker writes as it closes.
    pub(super) fn read(&mut self, bytes: &mut Vec<u8>, limit: usize) -> bool {
        let start = bytes.len();
        let taken = (&mut self.file)
            .take(limit as u64)
            .read_to_end(bytes)
            .is_err();
        if taken {
            bytes.truncate(start);
        }
        taken
    }
}

pub(super) struct Sink {
    file: File,
}

impl Sink {
    pub(super) fn open(events: &Path) -> Option<Sink> {
        let file = append_to(events).ok()?;
        Some(Sink { file })
    }

    /// One write per line, so a line never interleaves with another writer's.
    pub(super) fn send(&mut self, line: &[u8]) {
        let _ = self.file.write_all(&framed(line));
    }

    pub(super) fn deliver(&mut self, line: &[u8]) -> io::Result<()> {
        self.file
            .write_all(&framed(line))
            .map_err(|_| io::Error::other("the worker could not report its case failure"))
    }
}

impl Drop for Sink {
    /// The empty line that tells the tail this worker is done.
    fn drop(&mut self) {
        let _ = self.file.write_all(b"\n");
    }
}

fn framed(line: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(line.len() + 1);
    framed.extend_from_slice(line);
    framed.push(b'\n');
    framed
}

/// Creates the empty file `path`, which only this account can read and write.
pub(super) fn create(path: &Path) -> io::Result<()> {
    let mut create = OpenOptions::new();
    create.write(true).create_new(true);
    private_file(&mut create);
    create.open(path).map(drop)
}

/// The file at `path`, which its coordinator created, to write at its end.
pub(super) fn append_to(path: &Path) -> io::Result<File> {
    existing(OpenOptions::new().append(true), path)
}

/// Opens the file at `path` as `open` says, and nothing else that lies there, such as a link.
pub(super) fn existing(open: &mut OpenOptions, path: &Path) -> io::Result<File> {
    no_follow(open);
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

#[cfg(unix)]
pub(super) fn private_folder() -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .prefix("fastgate-events-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

/// Windows has no mode bits: a folder in the account's own temporary folder takes its owner-only
/// access list.
#[cfg(not(unix))]
pub(super) fn private_folder() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("fastgate-events-")
        .tempdir()
}

#[cfg(unix)]
fn private_file(open: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    open.mode(0o600);
}

#[cfg(not(unix))]
fn private_file(_: &mut OpenOptions) {}

#[cfg(unix)]
fn no_follow(open: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    open.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
}

#[cfg(not(unix))]
fn no_follow(_: &mut OpenOptions) {}

#[cfg(any(test, feature = "test-link"))]
pub(super) fn write_raw(events: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(events)?;
    file.write_all(bytes)?;
    file.write_all(b"\n")
}
