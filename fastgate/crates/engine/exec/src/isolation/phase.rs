//! Where a unit stands, from its creation to its proved end. A unit reaches `Retired` only from a
//! census that met its backend's bar, never from an exit status, so a tree that outlived its
//! leader keeps its room until it is shown gone.

use super::handle::Census;
use super::stop::{StopEvent, StopPlan, StopReason};
use crate::capabilities::{Applied, Proof};
use std::time::Instant;

/// A move a machine's table does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Illegal {
    pub from: &'static str,
    pub event: &'static str,
}

impl Illegal {
    pub(super) const fn new(from: &'static str, event: &'static str) -> Self {
        Self { from, event }
    }
}

impl std::fmt::Display for Illegal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no move from {} on {}", self.from, self.event)
    }
}

/// Where a unit stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitPhase {
    Creating,
    /// Made, with the limits read back, and nothing released into it yet.
    Armed(Applied),
    Populated,
    /// The leader exited; other processes may be left.
    Draining,
    Stopping(StopPlan),
    Retired(Proof),
    /// It could not be shown gone before its deadline.
    Lost(String),
    Failed(String),
}

/// What moves a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitEvent {
    Created(Applied),
    CreateFailed(String),
    /// The first payload was let run.
    Released,
    LeaderExited,
    StopAsked {
        reason: StopReason,
        at: Instant,
    },
    Stop(StopEvent),
    /// What a census found. `bar` is the proof the unit's backend needs.
    Census {
        census: Census,
        bar: Proof,
    },
    /// The leftover grace after the leader's exit passed at `at` with processes still there.
    LeftoversAt(Instant),
    Deadline,
}

impl UnitPhase {
    /// The one move function. A move the table does not list is `Illegal`.
    pub fn advance(self, event: UnitEvent) -> Result<Self, Illegal> {
        let illegal = Illegal::new(self.name(), event.name());
        match (self, event) {
            (Self::Creating, UnitEvent::Created(applied)) => Ok(Self::Armed(applied)),
            (Self::Creating, UnitEvent::CreateFailed(why)) => Ok(Self::Failed(why)),
            (Self::Armed(_), UnitEvent::Released) => Ok(Self::Populated),
            (Self::Populated, UnitEvent::LeaderExited) => Ok(Self::Draining),
            (
                Self::Armed(_) | Self::Populated | Self::Draining,
                UnitEvent::StopAsked { reason, at },
            ) => Ok(Self::Stopping(StopPlan::ask(reason, at))),
            (Self::Stopping(plan), UnitEvent::Stop(event)) => {
                plan.advance(event).map(Self::Stopping).map_err(|_| illegal)
            }
            (Self::Draining, UnitEvent::LeftoversAt(at)) => {
                Ok(Self::Stopping(StopPlan::ask(StopReason::Leftovers, at)))
            }
            (phase @ (Self::Draining | Self::Stopping(_)), UnitEvent::Census { census, bar }) => {
                Ok(match census {
                    Census::Empty(proof) if proof.meets(bar) => Self::Retired(proof),
                    _ => phase,
                })
            }
            (phase @ (Self::Armed(_) | Self::Populated), UnitEvent::Census { .. }) => Ok(phase),
            (Self::Draining | Self::Stopping(_), UnitEvent::Deadline) => Ok(Self::Lost(
                "the unit was not shown empty before its deadline".into(),
            )),
            _ => Err(illegal),
        }
    }

    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Armed(_) => "armed",
            Self::Populated => "populated",
            Self::Draining => "draining",
            Self::Stopping(_) => "stopping",
            Self::Retired(_) => "retired",
            Self::Lost(_) => "lost",
            Self::Failed(_) => "failed",
        }
    }
}

impl UnitEvent {
    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::Created(_) => "created",
            Self::CreateFailed(_) => "create-failed",
            Self::Released => "released",
            Self::LeaderExited => "leader-exited",
            Self::StopAsked { .. } => "stop-asked",
            Self::Stop(_) => "stop",
            Self::Census { .. } => "census",
            Self::LeftoversAt(_) => "leftovers",
            Self::Deadline => "deadline",
        }
    }
}

#[cfg(test)]
mod tests;
