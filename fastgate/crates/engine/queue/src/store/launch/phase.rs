//! How far a run's command has got, derived from its flat launch record, and the one function that
//! moves it. The record's fields stay as they are on disk; [`LaunchPhase::read`] is the only place
//! that turns them into a phase, and [`LaunchRecord::advance`] the only place that writes a move.

use super::{LaunchRecord, Stage};
use crate::scope::SliceOwnership;
use fastgate_base::process::{Birth, BootToken, Identity};
use fastgate_exec::isolation::handle::Handle;
use std::path::PathBuf;

/// How far a run's command has got, with the unit its record names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPhase {
    /// The lease is granted and the command has not been started. A record this version writes
    /// names no unit here; one that does is still read from that unit.
    Admitted { unit: Option<Handle> },
    /// The command is being started and the record names no unit yet.
    Launching,
    /// The command is being started in the unit the record names.
    UnitRecorded(Handle),
    /// The launcher owns the tree. A record that names no launcher is from a writer that did not
    /// record one.
    Started {
        supervisor: Option<Identity>,
        unit: Option<Handle>,
    },
    /// The command has exited; leftovers in its unit are being stopped.
    Ended { unit: Option<Handle> },
    /// A stage a later version wrote. Its command may run.
    Unknown { unit: Option<Handle> },
}

/// One change to a launch record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchMove {
    /// The starter begins the command under the acknowledgement it reserved.
    MarkLaunching { ack: String },
    /// The starter names the slice the command will run in, and what proves the manager made it.
    ConfirmUnit {
        slice: String,
        dir: PathBuf,
        scope: String,
        ownership: SliceOwnership,
    },
    /// The launcher takes the tree as its supervisor, `(pid, start ticks)`.
    Attach {
        supervisor: (u32, u64),
        tree: AttachedTree,
    },
    /// The command has exited.
    End,
    /// The command never started; what was recorded of its slice is dropped.
    FinishUnstarted,
}

/// The tree a launcher attaches to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttachedTree {
    /// The slice the record names, now proved by this ownership claim.
    Slice(SliceOwnership),
    /// The launcher's own process group, which it leads.
    Group,
    /// A unit the launcher made through a backend that names it by a handle of its own: a run
    /// Job it holds, or the session it leads.
    Unit(Handle),
}

/// A move the phase does not allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Illegal {
    pub from: &'static str,
    pub event: &'static str,
}

impl std::fmt::Display for Illegal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a launch at {} cannot take {}", self.from, self.event)
    }
}

impl LaunchPhase {
    /// The phase `record` is in: its stage, and the unit and supervisor its flat fields name.
    pub fn read(record: &LaunchRecord) -> Self {
        let unit = recorded_unit(record);
        match record.stage {
            Stage::Admitted => Self::Admitted { unit },
            Stage::Launching => match unit {
                Some(unit) => Self::UnitRecorded(unit),
                None => Self::Launching,
            },
            Stage::Running => Self::Started {
                supervisor: record
                    .supervisor
                    .map(|(pid, start)| identity(record, pid, start)),
                unit,
            },
            Stage::Ended => Self::Ended { unit },
            Stage::Unknown => Self::Unknown { unit },
        }
    }

    /// The unit the record names, in any phase.
    pub fn unit(&self) -> Option<&Handle> {
        match self {
            Self::Admitted { unit }
            | Self::Started { unit, .. }
            | Self::Ended { unit }
            | Self::Unknown { unit } => unit.as_ref(),
            Self::UnitRecorded(unit) => Some(unit),
            Self::Launching => None,
        }
    }

    /// The launcher the record names as the tree's supervisor.
    pub fn supervisor(&self) -> Option<&Identity> {
        match self {
            Self::Started { supervisor, .. } => supervisor.as_ref(),
            _ => None,
        }
    }

    /// What the unit this phase names shows, asked of `ask` with the supervisor the record names;
    /// `None` when it names no unit.
    pub(crate) fn unit_presence(
        &self,
        ask: &dyn Fn(&Handle, Option<&Identity>) -> fastgate_exec::isolation::handle::Presence,
    ) -> Option<fastgate_exec::isolation::handle::Presence> {
        self.unit().map(|unit| ask(unit, self.supervisor()))
    }

    /// Whether the command is still being started: no launcher has attached yet.
    pub fn starting(&self) -> bool {
        matches!(self, Self::Launching | Self::UnitRecorded(_))
    }

    /// The slice's ownership claim, when the record names a slice.
    pub fn ownership(&self) -> Option<&SliceOwnership> {
        match self.unit() {
            Some(Handle::Slice { ownership, .. }) => Some(ownership),
            _ => None,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Admitted { .. } => "admitted",
            Self::Launching => "launching",
            Self::UnitRecorded(_) => "unit-recorded",
            Self::Started { .. } => "started",
            Self::Ended { .. } => "ended",
            Self::Unknown { .. } => "unknown",
        }
    }
}

impl LaunchMove {
    fn name(&self) -> &'static str {
        match self {
            Self::MarkLaunching { .. } => "mark-launching",
            Self::ConfirmUnit { .. } => "confirm-unit",
            Self::Attach {
                tree: AttachedTree::Slice(_),
                ..
            } => "attach-slice",
            Self::Attach {
                tree: AttachedTree::Group,
                ..
            } => "attach-group",
            Self::Attach {
                tree: AttachedTree::Unit(_),
                ..
            } => "attach-unit",
            Self::End => "end",
            Self::FinishUnstarted => "finish-unstarted",
        }
    }
}

impl LaunchRecord {
    /// Applies `step` to the record's flat fields, as today's writers did, when the phase allows
    /// it. A launch ends from any phase, and one that already ended or that a later version wrote
    /// writes the end again, because the writer has already matched the record's acknowledgement
    /// and a cleanup that failed after it may need to settle the same record. Only a launch whose
    /// launcher attached cannot be finished as never started.
    pub(crate) fn advance(&mut self, step: LaunchMove) -> Result<(), Illegal> {
        let from = LaunchPhase::read(self);
        let illegal = Illegal {
            from: from.name(),
            event: step.name(),
        };
        match (&from, step) {
            (LaunchPhase::Admitted { .. }, LaunchMove::MarkLaunching { ack }) => {
                self.stage = Stage::Launching;
                self.ack = Some(ack);
            }
            (
                LaunchPhase::Launching | LaunchPhase::UnitRecorded(Handle::Slice { .. }),
                LaunchMove::ConfirmUnit {
                    slice,
                    dir,
                    scope,
                    ownership,
                },
            ) => {
                self.slice = Some(slice);
                self.slice_dir = Some(dir);
                self.scope = Some(scope);
                self.slice_ownership = ownership;
            }
            (
                LaunchPhase::UnitRecorded(Handle::Slice { .. }),
                LaunchMove::Attach {
                    supervisor,
                    tree: AttachedTree::Slice(ownership),
                },
            ) => {
                self.supervisor = Some(supervisor);
                self.slice_ownership = ownership;
                self.stage = Stage::Running;
            }
            (
                LaunchPhase::Launching | LaunchPhase::UnitRecorded(Handle::Group { .. }),
                LaunchMove::Attach {
                    supervisor,
                    tree: AttachedTree::Group,
                },
            ) => {
                self.supervisor = Some(supervisor);
                self.group = Some(supervisor);
                self.stage = Stage::Running;
            }
            (
                LaunchPhase::Launching,
                LaunchMove::Attach {
                    supervisor,
                    tree: AttachedTree::Unit(unit),
                },
            ) => {
                self.supervisor = Some(supervisor);
                self.unit = Some(unit);
                self.stage = Stage::Running;
            }
            (
                LaunchPhase::Admitted { .. }
                | LaunchPhase::Launching
                | LaunchPhase::UnitRecorded(_)
                | LaunchPhase::Started { .. }
                | LaunchPhase::Ended { .. }
                | LaunchPhase::Unknown { .. },
                LaunchMove::End,
            ) => self.stage = Stage::Ended,
            (
                LaunchPhase::Admitted { .. }
                | LaunchPhase::Launching
                | LaunchPhase::UnitRecorded(_)
                | LaunchPhase::Started {
                    supervisor: None, ..
                }
                | LaunchPhase::Ended { .. }
                | LaunchPhase::Unknown { .. },
                LaunchMove::FinishUnstarted,
            ) => {
                self.stage = Stage::Ended;
                self.slice = None;
                self.slice_dir = None;
                self.scope = None;
                self.slice_ownership = SliceOwnership::default();
            }
            _ => return Err(illegal),
        }
        Ok(())
    }
}

/// The unit a record names: the unit it keeps whole when it keeps one, else from its flat fields,
/// its slice when it names one, else its process group.
fn recorded_unit(record: &LaunchRecord) -> Option<Handle> {
    if let Some(unit) = &record.unit {
        return Some(unit.clone());
    }
    if let Some(dir) = &record.slice_dir {
        return Some(Handle::Slice {
            unit: record.slice.clone().unwrap_or_default(),
            dir: dir.clone(),
            ownership: record.slice_ownership.clone(),
        });
    }
    record.group.map(|(pid, start)| Handle::Group {
        leader: identity(record, pid, start),
    })
}

/// A process the record names by its ID and start ticks on the boot it was written on. A unit kept
/// whole names its holder with the birth its platform gives, which wins for the same process.
fn identity(record: &LaunchRecord, pid: u32, start: u64) -> Identity {
    if let Some(holder) = record.unit.as_ref().and_then(Handle::holder)
        && holder.pid == pid
    {
        return holder.clone();
    }
    Identity {
        pid,
        birth: Birth::LinuxTicks {
            ticks: start,
            boot: BootToken::new(record.boot_id.clone().unwrap_or_default()),
        },
    }
}

#[cfg(test)]
mod tests;
