//! Reads the live tree and answers the questions a passing run asked.
//!
//! A [`Root`] is a directory held open; every question below it follows no link the label does
//! not name and stays on the root's mount. Each object is identified by its [`Stamp`], what
//! `statx` says about it in a fixed 80-byte form, and a stamp is [settled](Stamp::settled) once
//! the clock has passed its ctime, after which any change moves it.
//!
//! The answers:
//! - [`Root::resolve`] walks a path one component at a time, giving each folder entered, each link
//!   crossed with its raw target, and the errno of the first component that failed;
//! - [`Root::stat`] and [`stat_pass`] stamp labels, the second on many threads;
//! - [`Root::read`] and [`Root::read_exec`] are guarded reads: a content digest proved between two
//!   equal, settled stamps, and for an executed file its exec bits, refused with a set-ID bit or
//!   file capabilities;
//! - [`Root::link`] gives a link's raw target and [`Root::list`] a folder's listing, both portable
//!   and raw;
//! - the [`Memo`] keeps each guarded read's digest by stamp, dated on this boot's clock, so a file
//!   is credited to a run when its stamp after the run has an entry made before it started.
//!
//! Weaker proof is never strict. A root on a file system outside the qualified list carries an
//! operational reason in its [`FileSystem`], and a read with no lease carries one in its
//! [`LeaseProof`]. No name the forbidden-name rule refuses is ever opened or stamped: every name
//! is checked before its lookup, those reached through a link included.

mod artifact_snapshot;
mod directory_anchor;
mod list;
mod memo;
mod pass;
mod probe;
mod pseudo;
mod read;
mod refused;
mod resolve;
mod root;
#[cfg(test)]
mod settle;
mod shared_temp;
mod stamp;
#[cfg(test)]
mod touched;

pub use artifact_snapshot::ArtifactSnapshot;
pub use directory_anchor::DirectoryAnchor;
pub use list::{Entry, Listing};
pub use memo::{MEMO_ENTRY_LEN, Memo, MemoEntry};
pub use pass::stat_pass;
pub use pseudo::{HostPseudo, host_pseudo, host_pseudo_question};
pub use read::{GuardedRead, Lease, LeaseProof, NoLease};
pub use refused::Refused;
pub use resolve::{End, LastLink, Resolution, Step};
pub use root::{FileSystem, KernelDevice, Root};
pub use shared_temp::{
    LeaseAncestor, SharedTemp, lease_ancestor_path, same_shared_temp, shared_temp_path,
    shared_temp_traversal,
};
pub use stamp::{Coarse, Kind, Moment, STAMP_LEN, Stamp};
