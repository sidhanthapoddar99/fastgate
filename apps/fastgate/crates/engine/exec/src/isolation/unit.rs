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
#[cfg(target_os = "linux")]
mod retire;

#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub(super) use create::create_fake;
#[cfg(target_os = "linux")]
pub(super) use create::{create_group, create_slice, create_target, group_leader};
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub(super) use create::{refuse_beyond_nested, refuse_beyond_run, refuse_limits};
#[cfg(target_os = "linux")]
pub(super) use linux::{membership, presence};

#[cfg(target_os = "linux")]
use super::systemd::scope::{RunSlice, Slice, SliceClaim};
#[cfg(target_os = "linux")]
use crate::process::owned;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// Reads a unit's kill evidence once its processes have retired.
pub type UnitCheck = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// Pins the unit whose folder is given, below an enclosing unit, before work is let run in it, and
/// returns the check that reads its kill evidence after retirement. The owner of the enclosing
/// unit supplies it, because that owner holds the evidence the unit's manager keeps.
pub type HoldEvidence = fn(&Path, Option<Instant>) -> Result<UnitCheck, String>;

/// What names a unit before anything can run in it, for the caller to record.
#[cfg(target_os = "linux")]
pub enum Claim<'a> {
    /// A slice's ownership claim, recorded before the manager is asked for it and again once the
    /// manager made it.
    Slice(&'a SliceClaim),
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
    Enclosing { hold: HoldEvidence },
    /// A slice this process made, with the evidence held for it.
    #[cfg(target_os = "linux")]
    Slice {
        slice: Option<RunSlice>,
        evidence: Option<UnitCheck>,
    },
    /// A target's slice inside a run's slice this process made, which stops it with the run's.
    #[cfg(target_os = "linux")]
    Target { slice: Slice },
    /// This process's own group, whose trees it reaps as their subreaper.
    #[cfg(target_os = "linux")]
    Group,
    /// A fake backend's unit.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake(super::fake::unit::FakeUnit),
}

impl Unit {
    /// The slice this process runs inside, which its lease's launcher made and owns, with the
    /// limits read back from the lease's slice.
    #[cfg(target_os = "linux")]
    pub fn enclosing_slice(dir: PathBuf, applied: Applied, hold: HoldEvidence) -> Self {
        let unit = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            handle: Handle::Slice { unit, dir },
            applied,
            os: Os::Enclosing { hold },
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
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } => Kind::Systemd,
            #[cfg(target_os = "linux")]
            Os::Group => Kind::Group,
            #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
            Os::Fake(ref fake) => fake.profile().kind(),
        }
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
            Handle::Slice { dir, .. } => Some(dir),
            _ => None,
        }
    }

    /// How a unit made below this one holds its kill evidence, when this unit's owner supplies it.
    pub fn evidence(&self) -> Option<HoldEvidence> {
        match self.os {
            #[cfg(target_os = "linux")]
            Os::Enclosing { hold } => Some(hold),
            _ => None,
        }
    }

    /// The unit of the run's `index`th target or step, inside this one.
    #[cfg(target_os = "linux")]
    pub fn target(&self, index: usize) -> Option<Slice> {
        self.run_slice().map(|slice| slice.target(index))
    }

    /// One part of a target, with its own memory peak and scope names.
    #[cfg(target_os = "linux")]
    pub fn part(&self, target: usize, part: usize) -> Option<Slice> {
        self.run_slice().map(|slice| slice.part(target, part))
    }

    #[cfg(target_os = "linux")]
    fn run_slice(&self) -> Option<&RunSlice> {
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
        #[cfg(not(target_os = "linux"))]
        match self.os {}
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
