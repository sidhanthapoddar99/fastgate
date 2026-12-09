//! A unit this process made or runs inside: its name, the limits read back from it, and how it
//! ends. A unit this process made is stopped when it drops, so it ends on every return path.

use super::handle::Handle;
use crate::capabilities::{Applied, Kind};
use std::path::Path;
use std::time::Instant;

#[cfg(target_os = "linux")]
use super::spec::{Level, UnitSpec};
#[cfg(target_os = "linux")]
use super::systemd::scope::{RunSlice, Slice, SliceClaim, StartFailure};
#[cfg(target_os = "linux")]
use crate::capabilities::Limit;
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
    Slice(&'a SliceClaim),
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
    /// This process's own group, whose trees it reaps as their subreaper.
    #[cfg(target_os = "linux")]
    Group,
}

impl Unit {
    /// The slice this process runs inside, which its lease's launcher made and owns.
    #[cfg(target_os = "linux")]
    pub fn enclosing_slice(dir: PathBuf, hold: HoldEvidence) -> Self {
        let unit = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            handle: Handle::Slice { unit, dir },
            applied: Applied::not_asked(),
            os: Os::Enclosing { hold },
        }
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The limits read back from the unit after it was made. A unit this process did not make has
    /// no limit of its own here; its owner read them.
    pub fn applied(&self) -> &Applied {
        &self.applied
    }

    pub fn kind(&self) -> Kind {
        match self.os {
            #[cfg(target_os = "linux")]
            Os::Enclosing { .. } | Os::Slice { .. } => Kind::Systemd,
            #[cfg(target_os = "linux")]
            Os::Group => Kind::Group,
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
            Handle::Group { .. } => None,
        }
    }

    /// How a unit made below this one holds its kill evidence, when this unit's owner supplies it.
    pub fn evidence(&self) -> Option<HoldEvidence> {
        match self.os {
            #[cfg(target_os = "linux")]
            Os::Enclosing { hold } => Some(hold),
            #[cfg(target_os = "linux")]
            Os::Slice { .. } | Os::Group => None,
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
            Os::Enclosing { .. } | Os::Group => None,
        }
    }

    /// Ends a unit this process made: reads its kill evidence, stops it and waits for it to retire.
    /// A unit this process only runs inside is left to its owner.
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

/// A run's own slice, nested in `parent` when given, with swap off read back. It is recorded for a
/// signal to stop before the manager accepts it, and its kill evidence is held through `parent`
/// before anything runs in it.
#[cfg(target_os = "linux")]
pub(super) fn create_slice(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    refuse_beyond_run(spec, "a systemd run slice")?;
    let deadline = spec.deadline;
    let slice = owned::prepare_slice(|| {
        RunSlice::start_until(
            &spec.name.registration,
            parent.and_then(Unit::dir),
            deadline,
            |claim| record(&Claim::Slice(claim)),
        )
        .map_err(|failure| match failure {
            StartFailure::Unsubmitted(why) => CreateFault::Unsubmitted(why),
            StartFailure::Retired(why) => CreateFault::Retired(why),
            StartFailure::Uncertain(why) => {
                owned::block_launches();
                CreateFault::Uncertain(why)
            }
        })
    })?;
    let evidence = match parent.and_then(Unit::evidence) {
        Some(hold) => match hold(&slice.dir, Some(deadline)) {
            Ok(check) => Some(check),
            Err(why) => {
                let stopped = slice.stop_until(deadline).is_ok();
                if stopped {
                    owned::release();
                }
                return Err(CreateFault::Evidence { why, stopped });
            }
        },
        None => None,
    };
    Ok(Unit {
        handle: Handle::Slice {
            unit: slice.name.clone(),
            dir: slice.dir.clone(),
        },
        applied: Applied {
            // The slice is confirmed only once its `memory.swap.max` reads 0.
            swap_off: Limit::Kernel(()),
            ..Applied::not_asked()
        },
        os: Os::Slice {
            slice: Some(slice),
            evidence,
        },
    })
}

/// This process's own group as a run's unit: it reaps the run's trees as their subreaper and holds
/// no limit, so a spec that asks one is refused.
#[cfg(target_os = "linux")]
pub(super) fn create_group(parent: Option<&Unit>, spec: &UnitSpec) -> Result<Unit, CreateFault> {
    refuse_beyond_run(spec, "a process group")?;
    if spec.swap_off {
        return Err(CreateFault::Unsubmitted(
            "a process group cannot turn swap off".into(),
        ));
    }
    if parent.is_some() {
        return Err(CreateFault::Unsubmitted(
            "a process group cannot be made inside another unit".into(),
        ));
    }
    let leader = fastgate_base::process::Identity::this()
        .map_err(|e| CreateFault::Unsubmitted(format!("this process could not be named: {e}")))?;
    owned::own(None);
    Ok(Unit {
        handle: Handle::Group { leader },
        applied: Applied::not_asked(),
        os: Os::Group,
    })
}

/// Refuses a spec beyond a run's own unit, which inherits every limit but swap from its parent.
#[cfg(target_os = "linux")]
fn refuse_beyond_run(spec: &UnitSpec, what: &str) -> Result<(), CreateFault> {
    let beyond = spec.name.level != Level::Lease
        || spec.memory.is_some()
        || spec.memory_soft.is_some()
        || spec.cpu.is_some()
        || spec.io_accounting;
    if beyond {
        return Err(CreateFault::Unsubmitted(format!(
            "{what} here takes only a run's own unit with every limit but swap inherited"
        )));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
