//! A unit this process made or runs inside: its name, the limits read back from it, and how it
//! ends. A unit this process made is stopped when it drops, so it ends on every return path.

use super::handle::Handle;
use crate::capabilities::{Applied, Described, Kind};
use std::path::Path;
use std::time::Instant;

#[cfg(target_os = "linux")]
mod create;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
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
pub(super) use create::{create_group, create_slice, create_target, group_leader};
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub(super) use create::{refuse_beyond_nested, refuse_beyond_run, refuse_limits, refuse_slice};
#[cfg(target_os = "linux")]
pub(super) use linux::{membership, presence, reopen_slice};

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
    /// A Job, made by this process or the run Job it runs inside.
    #[cfg(windows)]
    Job(windows::JobUnit),
    /// A session this process leads, or a process group inside one.
    #[cfg(target_os = "macos")]
    Darwin(macos::DarwinUnit),
}

impl Unit {
    /// The slice at `dir` that this process runs inside, which its lease's launcher made and owns,
    /// with the limits read back from it and the kill evidence its manager keeps. Only a host
    /// whose leases are slices has one; elsewhere there is none to enter.
    pub fn enclosing_lease_slice(dir: std::path::PathBuf, applied: Applied) -> Option<Self> {
        #[cfg(target_os = "linux")]
        return Some(Self::enclosing_slice(dir, applied, linux::hold_lease_unit));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (dir, applied);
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
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } | Os::Recorded { .. } => {
                Kind::Systemd
            }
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

    /// What a run or gate report says about this unit's limits, from the limits read back and the
    /// unit's evidence: `None` when every asked limit is held by the kernel, or when reports of
    /// this backend name no limits. Nothing is read from the unit in either case.
    pub fn limits(&self) -> Option<Described> {
        let kind = self.kind();
        kind.limits(&self.applied, || self.shown(kind))
    }

    /// The note a report gives the target whose unit this is, on how a memory limit acted on it,
    /// or `None` when none acted or reports of this backend give no such note.
    pub fn memory_note(&self) -> Option<String> {
        let kind = self.kind();
        kind.memory_note(|| self.shown(kind))
    }

    /// The footprint fastgate sampled and the budget it held when its policer killed this unit's
    /// work for memory, or `None` when it killed none.
    pub fn policed_kill(&self) -> Option<(u64, u64)> {
        match self.shown(self.kind()).cap {
            crate::capabilities::CapEvent::Policed { sampled, budget } => Some((sampled, budget)),
            _ => None,
        }
    }

    /// The unit's evidence, read to its backend's retirement bar.
    fn shown(&self, kind: Kind) -> crate::capabilities::Evidence {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        return self.seen(kind.retirement());
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = kind;
            match self.os {}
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
            #[cfg(target_os = "linux")]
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
        #[cfg(windows)]
        return self.close_job();
        #[cfg(target_os = "macos")]
        return self.close_darwin();
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        match self.os {}
    }
}

/// No unit can be made where no backend is built, so no stop can reach one.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Unit {
    pub fn stop(&self, step: super::stop::StopStep) -> Result<super::stop::StopSent, String> {
        let _ = step;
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
