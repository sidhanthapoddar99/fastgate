//! What the Linux backends do with a unit once it exists: start work in it, count its processes,
//! stop them, and answer for it by its name alone.

use super::{Os, Unit};
use crate::capabilities::{CapEvent, Evidence, PeakKind, Proof};
use crate::isolation::handle::{Census, Handle, Membership, Presence};
use crate::isolation::held::{self, Held};
use crate::isolation::stop::{StopSent, StopStep};
use crate::isolation::systemd::scope::{Environment, startup_prefix};
use crate::isolation::{group, systemd};
use fastgate_base::process::{Alive, Birth, Identity};
use rustix::process::Signal;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

impl Unit {
    /// Starts `command` in this unit, held behind the startup shell, which writes `marker` just
    /// before the workload's exec. A systemd unit takes work only in a target's slice, in a scope
    /// of its own that holds the process before it is returned.
    pub(in crate::isolation) fn spawn(&self, command: &Command, marker: &Path) -> io::Result<Held> {
        match &self.os {
            Os::Target { slice } => {
                let prefix = startup_prefix(Some(slice), marker, &[], Environment::default())
                    .map_err(io::Error::other)?;
                let child = held::launch(prefix, command, &[], held::Place::Beside)?;
                if let Err(why) = slice.place(child.id()) {
                    return Err(held::refuse(child, why));
                }
                held::hold(child, None)
            }
            Os::Group => {
                let prefix = startup_prefix(None, marker, &[], Environment::default())
                    .map_err(io::Error::other)?;
                held::hold(
                    held::launch(prefix, command, &[], held::Place::Beside)?,
                    None,
                )
            }
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Recorded { .. } => Err(io::Error::other(
                "a systemd unit takes work only in a target's slice",
            )),
            #[cfg(any(test, feature = "test-isolation"))]
            Os::Fake(fake) => fake.spawn(command, marker),
        }
    }

    /// The folders of the slices that hold this unit's work. A run in its lease's slice shares that
    /// slice with its launcher and with this process, so its work is in its targets' slices.
    fn folders(&self) -> Vec<PathBuf> {
        match &self.os {
            Os::Slice {
                slice: Some(home), ..
            } => home.slices().into_iter().map(|slice| slice.dir).collect(),
            _ => self.dir().into_iter().map(Path::to_owned).collect(),
        }
    }

    /// Whether the unit holds a process now.
    pub fn census(&self) -> Census {
        match &self.os {
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } | Os::Recorded { .. } => {
                let members = self
                    .folders()
                    .iter()
                    .try_fold(BTreeSet::new(), |mut all, dir| {
                        all.extend(systemd::members::members(dir)?);
                        Ok(all)
                    });
                match members {
                    Ok(found) if found.is_empty() => Census::Empty(Proof::Kernel),
                    Ok(found) => Census::Populated {
                        members: u32::try_from(found.len()).ok(),
                    },
                    Err(why) => Census::Unreadable(why),
                }
            }
            Os::Group => match group::members::descendants() {
                Ok(found) if found.is_empty() => Census::Empty(Proof::Observed),
                Ok(found) => Census::Populated {
                    members: u32::try_from(found.len()).ok(),
                },
                Err(why) => Census::Unreadable(why),
            },
            #[cfg(any(test, feature = "test-isolation"))]
            Os::Fake(fake) => fake.census(),
        }
    }

    /// Sends `step` to every process of the unit. Only a process that descends from this one is
    /// signalled, read after its pidfd is open, so a reused process ID is never signalled.
    ///
    /// A slice found again by its record is stopped by its manager instead, under the invocation
    /// its ownership claim names, and the call returns once the slice is shown gone. A hard stop
    /// gives up as soon as a manager call fails; a polite one also waits out a collection the
    /// manager may already have begun.
    pub fn stop(&self, step: StopStep) -> Result<StopSent, String> {
        let signal = match step {
            StopStep::Polite => Signal::TERM,
            StopStep::Hard => Signal::KILL,
        };
        match &self.os {
            Os::Recorded { slice, ownership } => {
                slice
                    .stop_owned(ownership, step == StopStep::Hard)
                    .map_err(|error| error.to_string())?;
            }
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } => {
                for dir in self.folders() {
                    crate::isolation::signal::Tree::Slice(&dir).signal(signal)?;
                }
            }
            Os::Group => {
                let found =
                    crate::isolation::signal::ordered(group::members::descendants()?, signal);
                group::members::signal_descendants(found, signal)?;
            }
            #[cfg(any(test, feature = "test-isolation"))]
            Os::Fake(fake) => return fake.stop(step),
        }
        Ok(StopSent::Sent(step))
    }

    /// What the unit showed about how it held and ended its work, once retired to `retirement`.
    pub fn seen(&self, retirement: Proof) -> Evidence {
        let kind = self.kind();
        let base = |cap| Evidence {
            peak: PeakKind::ChargedPages,
            polite_stop: kind.polite_stop(),
            escape: kind.escape(),
            retirement,
            cap,
            escaped: 0,
        };
        match &self.os {
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } | Os::Recorded { .. } => {
                base(kernel_kills(self.dir().expect("a slice unit has a folder")))
            }
            // A group holds no limit, so no limit can act on it.
            Os::Group => base(CapEvent::None),
            #[cfg(any(test, feature = "test-isolation"))]
            Os::Fake(fake) => fake.evidence(retirement),
        }
    }

    pub(super) fn note_retire(&self) {
        #[cfg(any(test, feature = "test-isolation"))]
        if let Os::Fake(fake) = &self.os {
            fake.note_retire();
        }
    }
}

/// The kernel's own count of processes it killed at the cap of the cgroup at `dir`, from its local
/// events: a kill in a cgroup below it, such as a producer's scope, is not counted here, because
/// each producer's held units read their own kills when they retire.
fn kernel_kills(dir: &Path) -> CapEvent {
    let path = dir.join("memory.events.local");
    let text = match fastgate_base::bounded_io::text(&path) {
        Ok(text) => text,
        Err(e) => return CapEvent::Unknown(format!("{} could not be read: {e}", path.display())),
    };
    match fastgate_base::kernel_files::keyed(&text, "oom_kill") {
        Some(0) => CapEvent::None,
        Some(count) => CapEvent::KernelKill { count },
        None => CapEvent::Unknown(format!("{} has no oom_kill count", path.display())),
    }
}

/// Whether `who` belongs to the unit `handle` names: under its cgroup folder, or in its group or
/// started by a process in it. `who` must still be alive after the read, so a reused process ID never answers.
pub(in crate::isolation) fn membership(handle: &Handle, who: &Identity) -> Membership {
    let placed = match handle {
        Handle::Slice { dir, .. } => {
            // This process reads its own placement through `/proc/self`, which names no other.
            let placed = if who.pid == std::process::id() {
                systemd::cgroup::own()
            } else {
                systemd::cgroup::of_process(who.pid)
            };
            placed.map(|placed| placed.starts_with(dir))
        }
        Handle::Group { leader } => group::members::in_group_tree(who.pid, leader.pid),
        #[cfg(any(test, feature = "test-isolation"))]
        Handle::Fake { id } => return crate::isolation::fake::unit::membership(*id, who),
    };
    match (who.alive(), placed) {
        (Alive::No, _) => Membership::NotMember,
        (Alive::Unknown(why), _) | (Alive::Yes, Err(why)) => Membership::Unknown(why),
        (Alive::Yes, Ok(true)) => Membership::Member,
        (Alive::Yes, Ok(false)) => Membership::NotMember,
    }
}

/// What a process that has only `handle` can tell about whether its unit still holds work. A
/// slice answers from its ownership claim and its cgroup tree's `populated` flag; a group is
/// present while its leader's group ID is still the run's and holds one.
pub(in crate::isolation) fn presence(handle: &Handle, ledger: Option<&Path>) -> Presence {
    match handle {
        Handle::Slice { dir, ownership, .. } => systemd::lease::presence::of(dir, ownership),
        Handle::Group { leader } => {
            let start = match &leader.birth {
                Birth::LinuxTicks { ticks, .. } => *ticks,
                _ => return Presence::Unknown("the group's leader has no Linux birth".into()),
            };
            group::members::presence(leader.pid, start, ledger)
        }
        #[cfg(any(test, feature = "test-isolation"))]
        Handle::Fake { .. } => Presence::Unknown("a fake unit is answered by its driver".into()),
    }
}

/// The lease slice a launch record names, found again so it can be stopped. A folder that is not
/// a fastgate slice of that name gives no unit, because a name alone carries no permission to stop.
pub(in crate::isolation) fn reopen_slice(
    unit: &str,
    dir: &Path,
    ownership: &systemd::lease::SliceOwnership,
) -> Result<Unit, String> {
    let slice = systemd::lease::Slice::from_dir(dir)
        .filter(|slice| slice.name == unit)
        .ok_or_else(|| format!("{} is not the run's slice", dir.display()))?;
    Ok(Unit {
        handle: Handle::Slice {
            unit: unit.to_owned(),
            dir: dir.to_path_buf(),
            ownership: ownership.clone(),
        },
        applied: crate::capabilities::Applied::not_asked(),
        os: Os::Recorded {
            slice,
            ownership: ownership.clone(),
        },
    })
}

/// A command scope is collected on exit and continues on OOM. Its pinned counters and
/// marks, including those of its target slice, outlive the scope's manager record.
pub(super) fn hold_lease_unit(
    dir: &Path,
    deadline: Option<std::time::Instant>,
    command: Option<(&systemd::scope::Slice, u32)>,
) -> Result<super::UnitCheck, String> {
    if let Some((slice, pid)) = command {
        let kills = slice.command_kills(dir, pid, deadline)?;
        return Ok(kill_check(dir, move || kills.killed()));
    }
    let unit = systemd::lease::HeldUnit::hold_until(dir, deadline)?;
    Ok(kill_check(dir, move || unit.killed()))
}

fn kill_check(
    dir: &Path,
    killed: impl FnOnce() -> Result<bool, String> + Send + 'static,
) -> super::UnitCheck {
    let name = dir.display().to_string();
    Box::new(move || {
        if killed()? {
            return Err(format!(
                "a process in {name} or its slice was {}",
                crate::isolation::KILLED_FOR_MEMORY
            ));
        }
        Ok(())
    })
}
