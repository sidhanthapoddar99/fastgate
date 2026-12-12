//! The link between a coordinator and the worker it starts: the worker's sealed report, the live
//! events a worker sends while it runs, and the proof that a worker's parent is the coordinator its
//! plan names. Only this module knows how a platform carries them.
//!
//! Two links exist. The native link, on Linux only, keeps a report in a memfd and carries events
//! over an abstract socket whose peer is checked by its kernel credentials. The portable link, on
//! every platform, keeps a report in an anonymous temporary file and carries events in an
//! append-only file per worker inside a private folder the coordinator owns. A test build on Linux
//! takes the portable link when `FG_TEST_LINK=portable`, so its code runs there too.

pub mod events;
pub mod report;

#[cfg(test)]
mod tests;

use fastgate_base::process::{Birth, Identity};
use std::io;

/// The variable a test build reads to take the portable link on Linux.
#[cfg(any(test, feature = "test-link"))]
pub const SELECT_ENV: &str = "FG_TEST_LINK";

/// How a coordinator and its workers exchange a report and events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// A memfd report and an abstract socket checked by its peer's credentials.
    #[cfg(target_os = "linux")]
    Native,
    /// A temporary-file report and an append-only event file per worker.
    Portable,
}

impl Link {
    /// The link this host uses: native on Linux, portable elsewhere. A test build on Linux takes
    /// the portable link when `FG_TEST_LINK=portable`.
    pub fn host() -> Link {
        #[cfg(target_os = "linux")]
        {
            if test_selects_portable() {
                Link::Portable
            } else {
                Link::Native
            }
        }
        #[cfg(not(target_os = "linux"))]
        Link::Portable
    }

    /// Whether this link checks that each event comes from the worker it expects.
    pub fn checks_peer(self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Link::Native => true,
            Link::Portable => false,
        }
    }

    /// Every link this platform builds, for tests that must pass under each.
    pub fn every() -> &'static [Link] {
        #[cfg(target_os = "linux")]
        {
            &[Link::Native, Link::Portable]
        }
        #[cfg(not(target_os = "linux"))]
        {
            &[Link::Portable]
        }
    }
}

/// Whether a test build was asked for the portable link. Any other value than `portable` or
/// `native` is a broken fixture, and a test that ran on the wrong link would pass for nothing.
#[cfg(all(target_os = "linux", any(test, feature = "test-link")))]
fn test_selects_portable() -> bool {
    match std::env::var(SELECT_ENV).as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("native") => false,
        Ok("portable") => true,
        other => panic!("{SELECT_ENV} must be `portable` or `native`, not {other:?}"),
    }
}

#[cfg(all(target_os = "linux", not(any(test, feature = "test-link"))))]
fn test_selects_portable() -> bool {
    false
}

/// This process as a worker's plan names its coordinator: its ID and its birth as one number.
pub fn this_process() -> io::Result<(u32, u64)> {
    let me = Identity::this()?;
    Ok((me.pid, birth_number(&me.birth)))
}

/// The birth of process `pid` as one number, or `None` when there is no such process or it cannot
/// be read.
pub fn birth_of(pid: u32) -> Option<u64> {
    Identity::of(pid)
        .ok()
        .flatten()
        .map(|who| birth_number(&who.birth))
}

/// Whether process `pid` born at `birth` still runs.
pub fn same_process(pid: u32, birth: u64) -> bool {
    birth_of(pid) == Some(birth)
}

/// Whether `named`, a coordinator as [`this_process`] named it, is this process's parent and still
/// runs. A parent that died is never the parent, even after a reaper adopted this process.
pub fn is_parent((pid, birth): (u32, u64)) -> bool {
    matches!(
        Identity::parent(),
        Ok(Some(parent)) if parent.pid == pid && birth_number(&parent.birth) == birth
    )
}

/// A birth as one number that orders births of one boot: Linux start ticks, macOS microseconds
/// since the epoch, Windows creation time. Records that name a process by `(pid, birth)` keep it.
fn birth_number(birth: &Birth) -> u64 {
    match birth {
        Birth::LinuxTicks { ticks, .. } => *ticks,
        Birth::Darwin {
            start_sec,
            start_usec,
        } => start_sec
            .saturating_mul(1_000_000)
            .saturating_add(*start_usec),
        Birth::Windows { creation } => *creation,
    }
}
