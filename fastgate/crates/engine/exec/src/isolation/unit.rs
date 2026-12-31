//! A unit this process made or runs inside: its name, the limits read back from it, and how it
//! ends. A unit this process made is stopped when it drops, so it ends on every return path.

use super::handle::Handle;
use crate::capabilities::{Applied, Kind};
use std::path::Path;
use std::time::Instant;

#[cfg(target_os = "linux")]
mod create;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod retire;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "macos")]
pub(super) use macos::create_darwin;
#[cfg(windows)]
pub(super) use windows::create_job;

#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub(super) use create::create_fake;
#[cfg(target_os = "linux")]
pub(super) use create::{create_group, create_slice};
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub(super) use create::{refuse_beyond_run, refuse_slice};
#[cfg(target_os = "linux")]
pub(super) use linux::{membership, presence, reopen_slice};

#[cfg(target_os = "linux")]
use super::systemd::scope::{RunHome, SliceClaim};
#[cfg(target_os = "linux")]
use crate::process::owned;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// Reads a unit's kill evidence once its processes have retired.
pub type UnitCheck = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// Pins the unit whose folder is given, below an enclosing unit, before work is let run in it, and
/// returns the check that reads its kill evidence after retirement. A command scope also
/// supplies its verified target slice and the process still held behind the startup gate.
pub type HoldEvidence =
    fn(&Path, Option<Instant>, Option<(&crate::producer::Slice, u32)>) -> Result<UnitCheck, String>;

/// What names a unit before anything can run in it, for the caller to record.
#[cfg(target_os = "linux")]
pub enum Claim<'a> {
    /// A slice's ownership claim, recorded before the manager is asked for it and again once the
    /// manager made it.
    Slice(&'a SliceClaim),
    /// The folder of the lease's slice that this process runs inside, which holds the targets.
    Lease(&'a Path),
    /// The name of a unit that is whole once it exists.
    Handle(&'a Handle),
}

/// Why a unit could not be made, and whether something may be left of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFault {
    /// Nothing was submitted.
    Unsubmitted(String),
    /// What was submitted is shown gone.
    Retired(String),
    /// A unit may be live or pending, so new launches are blocked.
    Uncertain(String),
    /// The unit was made but its evidence could not be held; `stopped` says whether the unit was
    /// then shown stopped.
    Evidence { why: String, stopped: bool },
}

impl CreateFault {
    pub fn why(&self) -> &str {
        match self {
            Self::Unsubmitted(why) | Self::Retired(why) | Self::Uncertain(why) => why,
            Self::Evidence { why, .. } => why,
        }
    }

    /// Whether something of the unit may still be there, so what records it must be kept.
    pub fn leaves_unit(&self) -> bool {
        matches!(
            self,
            Self::Uncertain(_) | Self::Evidence { stopped: false, .. }
        )
    }
}

/// A unit this process made or runs inside.
pub struct Unit {
    handle: Handle,
    applied: Applied,
    os: Os,
}

enum Os {
    /// A slice another process owns and this process runs inside.
    #[cfg(target_os = "linux")]
    Enclosing {
        hold: HoldEvidence,
        /// Whether that slice ends with this process, so its owner stops what this one leaves.
        ends_with_us: bool,
    },
    /// Where this process's targets go, with the evidence held for it: a slice this process made,
    /// or its lease's.
    #[cfg(target_os = "linux")]
    Slice {
        slice: Option<RunHome>,
        evidence: Option<UnitCheck>,
    },
    /// A lease slice another process made, found again by the name and ownership claim its
    /// launch record holds. Its manager stops it; this process neither made nor owns it.
    #[cfg(target_os = "linux")]
    Recorded {
        slice: super::systemd::lease::Slice,
        ownership: super::systemd::lease::SliceOwnership,
    },
    /// This process's own group, whose trees it reaps as their subreaper.
    #[cfg(target_os = "linux")]
    Group,
    /// A fake backend's unit.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake(super::fake::unit::FakeUnit),
    /// A Job this process made.
    #[cfg(windows)]
    Job(windows::JobUnit),
    /// A session this process leads, or a process group inside one.
    #[cfg(target_os = "macos")]
    Darwin(macos::DarwinUnit),
}

impl Unit {
    /// The slice at `dir` that this process runs inside, which its lease's launcher made and owns,
    /// with the limits read back from it and the kill evidence its manager keeps. Only a host
    /// whose leases are slices has one; elsewhere there is none to enter. `ends_with_us` says that
    /// this process is proved to be the lease's own command, whose exit ends the lease.
    pub fn enclosing_lease_slice(
        dir: std::path::PathBuf,
        applied: Applied,
        ends_with_us: bool,
    ) -> Option<Self> {
        #[cfg(target_os = "linux")]
        {
            let mut unit = Self::enclosing_slice(dir, applied, linux::hold_lease_unit);
            unit.os = Os::Enclosing {
                hold: linux::hold_lease_unit,
                ends_with_us,
            };
            Some(unit)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (dir, applied, ends_with_us);
            None
        }
    }

    /// The slice this process runs inside, which its lease's launcher made and owns, with the
    /// limits read back from the lease's slice.
    #[cfg(target_os = "linux")]
    pub fn enclosing_slice(dir: PathBuf, applied: Applied, hold: HoldEvidence) -> Self {
        let unit = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            handle: Handle::Slice {
                unit,
                dir,
                ownership: Default::default(),
            },
            applied,
            os: Os::Enclosing {
                hold,
                ends_with_us: false,
            },
        }
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The limits read back from the unit after it was made, or for a slice this process runs
    /// inside, from the lease's slice that holds them.
    pub fn applied(&self) -> &Applied {
        &self.applied
    }

    pub fn kind(&self) -> Kind {
        match self.os {
            #[cfg(target_os = "linux")]
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Recorded { .. } => Kind::Systemd,
            #[cfg(target_os = "linux")]
            Os::Group => Kind::Group,
            #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
            Os::Fake(ref fake) => fake.profile().kind(),
            #[cfg(windows)]
            Os::Job(_) => Kind::Job,
            #[cfg(target_os = "macos")]
            Os::Darwin(_) => Kind::Darwin,
        }
    }

    /// The footprint fastgate sampled and the budget it held when its policer killed this unit's
    /// work for memory, or `None` when it killed none.
    pub fn policed_kill(&self) -> Option<(u64, u64)> {
        match self.seen(self.kind().retirement()).cap {
            crate::capabilities::CapEvent::Policed { sampled, budget } => Some((sampled, budget)),
            _ => None,
        }
    }

    /// The first ledger write failure on this unit (such as exceeding 1 MiB), where the backend
    /// keeps a ledger.
    pub fn ledger_trouble(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        return self.darwin_ledger_trouble();
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// Whether units nested in this one can run side by side: only when each one's retirement can
    /// be told apart from its siblings'.
    pub fn parallel(&self) -> bool {
        match self.kind() {
            Kind::Systemd | Kind::Job | Kind::Darwin => true,
            Kind::Group => false,
        }
    }

    /// The folder of a slice unit, which a unit nested in it names as its parent.
    pub fn dir(&self) -> Option<&Path> {
        match &self.handle {
            #[cfg(target_os = "linux")]
            Handle::Slice { dir, .. } => Some(dir),
            _ => None,
        }
    }

    /// How a unit made below this one holds its kill evidence, when this unit's owner supplies it.
    pub fn evidence(&self) -> Option<HoldEvidence> {
        match self.os {
            #[cfg(target_os = "linux")]
            Os::Enclosing { hold, .. } => Some(hold),
            _ => None,
        }
    }

    /// Whether this unit's owner ends it, and all that is in it, once this process ends.
    #[cfg(target_os = "linux")]
    fn ends_with_us(&self) -> bool {
        matches!(
            self.os,
            Os::Enclosing {
                ends_with_us: true,
                ..
            }
        )
    }

    /// The slice of the run's `index`th target or step, inside this one; none where no slice
    /// holds the run.
    pub fn target(&self, index: usize) -> Option<crate::producer::Slice> {
        #[cfg(target_os = "linux")]
        return self.run_slice().map(|slice| slice.target(index));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = index;
            None
        }
    }

    /// The slice of one part of a target, with its own memory peak and scope names.
    pub fn part(&self, target: usize, part: usize) -> Option<crate::producer::Slice> {
        #[cfg(target_os = "linux")]
        return self.run_slice().map(|slice| slice.part(target, part));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (target, part);
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn run_slice(&self) -> Option<&RunHome> {
        match &self.os {
            Os::Slice { slice, .. } => slice.as_ref(),
            _ => None,
        }
    }

    /// Ends a unit this process made: reads its kill evidence, stops it and waits for it to retire.
    /// A unit this process only runs inside, or one its parent ends, is left to its owner.
    pub fn close(self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let mut unit = self;
            if let Os::Slice { slice, evidence } = &mut unit.os {
                let evidence = evidence.take().map_or(Ok(()), |check| check());
                let out = slice.take().expect("an open slice unit").stop();
                if out.is_ok() {
                    owned::release();
                }
                return out.and(evidence);
            }
            Ok(())
        }
        #[cfg(windows)]
        return self.close_job();
        #[cfg(target_os = "macos")]
        return self.close_darwin();
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Os::Slice { slice, .. } = &mut self.os
            && let Some(slice) = slice.take()
            && slice.stop().is_ok()
        {
            owned::release();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
