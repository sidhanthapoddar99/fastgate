//! The guarded read: a file's content digest, proved to belong to one settled stamp.
//!
//! It opens the file, takes a lease and stamps it, then requires the clock to have passed that
//! stamp's ctime before it reads a byte. From then on any change sets a later ctime, so a change
//! during the read moves the stamp, even on a file system that keeps one time per clock tick. It
//! reads and hashes every byte, stamps the file again, and keeps the digest only when both stamps
//! are equal and match the bytes read, so an equal stamp later means the same bytes.
//!
//! Settling the second stamp instead would not do: a write in the ctime's own tick, during the
//! read, leaves the stamp as it was, and the clock may pass that tick before the second stamp.
//!
//! One write the stamps cannot see: a write call that set the times before the first stamp and is
//! still copying its bytes while they are read. Only a read lease rules it out, because no lease
//! is granted while a writer holds the file open, so a read without one is operational.

mod lease;

pub use lease::{Lease, LeaseProof, NoLease};

use crate::probe::Probe;
use crate::root::check_label;
use crate::{Coarse, Kind, Memo, Moment, Refused, Root, Stamp};
use rustix::fd::AsFd;
use rustix::fs::{OFlags, fgetxattr_query};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

const CAPABILITY: &str = "security.capability";
const SET_ID: u32 = 0o6000;
const EXEC_BITS: u32 = 0o111;
const CHUNK: usize = 64 * 1024;

/// What a guarded read proved about one regular file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardedRead {
    stamp: Stamp,
    digest: [u8; 32],
    exec: Option<u32>,
    lease: LeaseProof,
    made: Moment,
}

impl GuardedRead {
    /// The settled stamp both observations gave.
    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    /// SHA-256 of the file's bytes.
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// For an exec read, the exec bits of the mode; `None` for a content read.
    pub fn exec_bits(&self) -> Option<u32> {
        self.exec
    }

    pub fn lease(&self) -> LeaseProof {
        self.lease
    }

    /// When the read was proved, on this boot's clock: after the second stamp matched the first.
    pub fn made(&self) -> Moment {
        self.made
    }

    #[cfg(test)]
    pub(crate) fn with(stamp: Stamp, digest: [u8; 32], made: Moment) -> Self {
        let lease = LeaseProof::Unavailable;
        Self {
            stamp,
            digest,
            exec: None,
            lease,
            made,
        }
    }
}

impl Root {
    /// A guarded read of the regular file at `label`.
    pub fn read(&self, label: &Path, lease: &dyn Lease) -> Result<GuardedRead, Refused> {
        guarded(self, label, Want::Content, lease, &Probe::LIVE)
    }

    /// A guarded read of an executed file: its content and its exec bits. A set-ID bit or file
    /// capabilities refuse it, because the run then had rights its answer cannot show.
    pub fn read_exec(&self, label: &Path, lease: &dyn Lease) -> Result<GuardedRead, Refused> {
        guarded(self, label, Want::Exec, lease, &Probe::LIVE)
    }

    /// Uses a dated digest after verifying the live file under a qualified root.
    pub fn read_from_memo(
        &self,
        label: &Path,
        stamp: Stamp,
        executable: bool,
        memo: &Memo,
    ) -> Option<GuardedRead> {
        let saved = memo.get(&stamp)?;
        if self.file_system().operational_reason().is_some() || !stamp.settled(Coarse::now()) {
            return None;
        }
        self.inspect(label, stamp, executable, |_| ()).ok()?;
        Some(GuardedRead {
            stamp,
            digest: *saved.digest(),
            exec: executable.then_some(stamp.mode() & EXEC_BITS),
            lease: saved.lease(),
            made: saved.made(),
        })
    }

    /// Reads a bounded file format through this root and checks that the handle still names
    /// the observed file. For executable formats this also rejects set-id and capability bits.
    pub fn inspect<T>(
        &self,
        label: &Path,
        expected: Stamp,
        executable: bool,
        read: impl FnOnce(&File) -> T,
    ) -> Result<T, Refused> {
        let checked = check_label(label)?;
        let before = self.stat(label)?;
        if before != expected || before.kind() != Kind::File {
            return Err(Refused::Changed);
        }
        let file = ordinary_file(self, checked)?;
        if Stamp::of_on(&file, self.mount())? != before {
            return Err(Refused::Changed);
        }
        if executable {
            exec_bits(&file, &before)?;
        }
        let value = read(&file);
        if Stamp::of_on(&file, self.mount())? != before || self.stat(label)? != before {
            return Err(Refused::Changed);
        }
        Ok(value)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Content,
    Exec,
}

/// A non-regular file is refused from its stamp before any open, so a FIFO or a device is never
/// opened. The open itself is non-blocking in case one replaced the file in between.
fn guarded(
    root: &Root,
    label: &Path,
    want: Want,
    lease: &dyn Lease,
    probe: &Probe<'_>,
) -> Result<GuardedRead, Refused> {
    let (file, held, first) = open_settled(root, label, lease, probe)?;
    let (digest, length) = hash(&file)?;
    let exec = match want {
        Want::Content => None,
        Want::Exec => Some(exec_bits(&file, &first)?),
    };
    (probe.between)();
    let second = Stamp::of_on(&file, root.mount())?;
    if second != first || length != second.size() {
        return Err(Refused::Changed);
    }
    if held == LeaseProof::Held && !lease.kept(file.as_fd()) {
        return Err(Refused::LeaseBroken);
    }
    let made = Moment::now()?;
    Ok(GuardedRead {
        stamp: second,
        digest,
        exec,
        lease: held,
        made,
    })
}

/// Opens the regular file at `label` and takes the lease and the first stamp, which must be the
/// one the name gave before the open and must already be settled.
fn open_settled(
    root: &Root,
    label: &Path,
    lease: &dyn Lease,
    probe: &Probe<'_>,
) -> Result<(File, LeaseProof, Stamp), Refused> {
    let checked = check_label(label)?;
    let before = root.stat(label)?;
    if before.kind() != Kind::File {
        return Err(Refused::Kind(before.kind()));
    }
    let file = ordinary_file(root, checked)?;
    let held = lease.take(file.as_fd()).map_err(Refused::Errno)?;
    let first = Stamp::of_on(&file, root.mount())?;
    if first != before {
        return Err(Refused::Changed);
    }
    if !first.settled((probe.coarse)()) {
        return Err(Refused::Unsettled);
    }
    Ok((file, held, first))
}

fn ordinary_file(root: &Root, label: &[u8]) -> Result<File, Refused> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY;
    root.open(label, flags).map(File::from)
}

fn hash(mut file: &File) -> Result<([u8; 32], u64), Refused> {
    let mut digest = Sha256::new();
    let mut buffer = [0; CHUNK];
    let mut length = 0_u64;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok((digest.finalize().into(), length)),
            Ok(read) => {
                digest.update(&buffer[..read]);
                length += read as u64;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                let errno = Errno::from_io_error(&error).unwrap_or(Errno::IO);
                return Err(Refused::Errno(errno));
            }
        }
    }
}

fn exec_bits(file: &File, stamp: &Stamp) -> Result<u32, Refused> {
    if stamp.mode() & SET_ID != 0 {
        return Err(Refused::SetId);
    }
    match fgetxattr_query(file, CAPABILITY) {
        Ok(_) => Err(Refused::Capabilities),
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(stamp.mode() & EXEC_BITS),
        Err(errno) => Err(Refused::Errno(errno)),
    }
}

#[cfg(test)]
mod tests;
