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
use std::io;
use std::path::Path;
use std::process::Command;

impl Unit {
    /// Starts `command` in this unit, held behind the startup shell, which writes `marker` just
    /// before the workload's exec. A systemd unit takes work only in a target's slice, in a scope
    /// of its own that is seen under that slice before the process is returned.
    pub(in crate::isolation) fn spawn(&self, command: &Command, marker: &Path) -> io::Result<Held> {
        match &self.os {
            Os::Target { slice } => {
                let prefix = slice.prefix(marker, &[]).map_err(io::Error::other)?;
                let child = held::launch(prefix, command, &[], false)?;
                if let Err(why) = slice.producer_scope(child.id(), None) {
                    return Err(held::refuse(child, why));
                }
                held::hold(child, None)
            }
            Os::Group => {
                let prefix = startup_prefix(None, marker, &[], Environment::default())
                    .map_err(io::Error::other)?;
                held::hold(held::launch(prefix, command, &[], false)?, None)
            }
            Os::Enclosing { .. } | Os::Slice { .. } => Err(io::Error::other(
                "a systemd unit takes work only in a target's slice",
            )),
            #[cfg(any(test, feature = "test-isolation"))]
            Os::Fake(fake) => fake.spawn(command, marker),
        }
    }

    /// Whether the unit holds a process now.
    pub fn census(&self) -> Census {
        match &self.os {
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } => {
                let dir = self.dir().expect("a slice unit has a folder");
                match systemd::members::members(dir) {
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
    pub fn stop(&self, step: StopStep) -> Result<StopSent, String> {
        let signal = match step {
            StopStep::Polite => Signal::TERM,
            StopStep::Hard => Signal::KILL,
        };
        match &self.os {
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } => {
                let dir = self.dir().expect("a slice unit has a folder");
                crate::isolation::signal::Tree::Slice(dir).signal(signal)?;
            }
            Os::Group => {
                group::members::signal_descendants(group::members::descendants()?, signal)?;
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
            Os::Enclosing { .. } | Os::Slice { .. } | Os::Target { .. } => {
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

/// The kernel's own count of processes it killed at the cap of the cgroup at `dir`.
fn kernel_kills(dir: &Path) -> CapEvent {
    let path = dir.join("memory.events.local");
    let text = match fastgate_base::bounded_io::text(&path) {
        Ok(text) => text,
        Err(e) => return CapEvent::Unknown(format!("{} could not be read: {e}", path.display())),
    };
    match text
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .and_then(|count| count.trim().parse::<u64>().ok())
    {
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
            systemd::cgroup::of_process(who.pid).map(|placed| placed.starts_with(dir))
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
/// slice is present while its cgroup tree holds a process; a group while its leader's group ID is
/// still the run's and holds one.
pub(in crate::isolation) fn presence(handle: &Handle) -> Presence {
    match handle {
        Handle::Slice { dir, .. } => match systemd::members::members(dir) {
            Ok(found) if found.is_empty() => Presence::Absent,
            Ok(_) => Presence::Present,
            Err(why) => Presence::Unknown(why),
        },
        Handle::Group { leader } => {
            let start = match &leader.birth {
                Birth::LinuxTicks { ticks, .. } => *ticks,
                _ => return Presence::Unknown("the group's leader has no Linux birth".into()),
            };
            group::members::presence(leader.pid, start)
        }
        #[cfg(any(test, feature = "test-isolation"))]
        Handle::Fake { .. } => Presence::Unknown("a fake unit is answered by its driver".into()),
    }
}
