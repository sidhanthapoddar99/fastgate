//! The seam where a read lease guards a read.
//!
//! A read lease is granted only while nobody holds the file open for writing, a writable shared
//! mapping included, and it breaks when someone opens it so. Held across a read, it closes the
//! hole where a page dirtied before the read is written again with no time moving. No safe binding
//! in the pinned crates sets one, so the only lease here is [`NoLease`], and every read through it
//! is operational.

use rustix::fd::BorrowedFd;
use rustix::io::Errno;

/// The operational reason for a read no lease guarded.
const NO_READ_LEASE: &str = "no read lease";

/// Whether a read lease guarded one read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LeaseProof {
    /// A lease was taken before the first stamp and still held after the second.
    Held,
    /// No lease could be taken, so a writable mapping made before the read is not ruled out.
    Unavailable,
}

impl LeaseProof {
    /// Why an answer from this read belongs in the operational lane, or `None` when a lease
    /// guarded it.
    pub fn operational_reason(self) -> Option<&'static str> {
        match self {
            Self::Held => None,
            Self::Unavailable => Some(NO_READ_LEASE),
        }
    }
}

/// Takes and checks a read lease around one guarded read.
pub trait Lease: Sync {
    /// Takes a read lease on the opened file, before its first stamp. An error refuses the read,
    /// such as `EAGAIN` while someone holds the file open for writing.
    fn take(&self, file: BorrowedFd<'_>) -> Result<LeaseProof, Errno>;

    /// After the second stamp of a read whose lease was held: whether it is still held. The lease
    /// is released either way.
    fn kept(&self, file: BorrowedFd<'_>) -> bool;
}

/// The lease every read gets today: none, reported as [`LeaseProof::Unavailable`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoLease;

impl Lease for NoLease {
    fn take(&self, _file: BorrowedFd<'_>) -> Result<LeaseProof, Errno> {
        Ok(LeaseProof::Unavailable)
    }

    fn kept(&self, _file: BorrowedFd<'_>) -> bool {
        false
    }
}
