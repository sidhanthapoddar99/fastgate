//! How a stop escalates: the first step, a hard stop once the grace has passed, and giving up once
//! twice the grace has passed after that with the tree still there. The launcher, the coordinator and
//! the case supervisor follow this one rule.

use std::time::{Duration, Instant};

/// A move a machine's table does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Illegal {
    pub from: &'static str,
    pub event: &'static str,
}

impl Illegal {
    pub(in crate::isolation) const fn new(from: &'static str, event: &'static str) -> Self {
        Self { from, event }
    }
}

impl std::fmt::Display for Illegal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no move from {} on {}", self.from, self.event)
    }
}

/// One step of a stop: ask the tree to end, or kill it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopStep {
    Polite,
    Hard,
}

/// What a backend did with a step it was asked to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopSent {
    Sent(StopStep),
    /// The backend has no such step; the caller sends the hard step at once.
    Unavailable {
        step: StopStep,
        why: &'static str,
    },
}

/// Why a stop was asked for. The reason picks the first step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// A cancel or an interrupt asked the run to end.
    Cancel,
    /// The supervisor could no longer watch the run, so it ends it.
    Trouble,
    /// Processes outlived the leader by more than the grace.
    Leftovers,
    /// The run crossed a limit: memory, pressure, temporary space or writes.
    OverLimit,
    /// The process that started this foreground run is gone, so the run ends at once.
    OwnerGone,
}

impl StopReason {
    /// The step a stop for this reason starts with: a run over a limit or whose owner died is
    /// killed at once; anything else is first asked to end.
    pub const fn first(self) -> StopStep {
        match self {
            Self::OverLimit | Self::OwnerGone => StopStep::Hard,
            Self::Cancel | Self::Trouble | Self::Leftovers => StopStep::Polite,
        }
    }
}

/// Where a stop stands. `at` is when it got there, and the next escalation counts from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopPlan {
    /// Asked for; its first step has not gone out.
    Asked {
        reason: StopReason,
        at: Instant,
    },
    PoliteSent {
        reason: StopReason,
        at: Instant,
    },
    HardSent {
        reason: StopReason,
        at: Instant,
    },
    /// The tree was still there twice the grace after the hard step.
    Unkillable {
        reason: StopReason,
    },
}

/// What moves a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopEvent {
    /// The first step went out, or the backend had none.
    Sent(StopSent),
    /// Time passed; `grace` is the grace this step allows.
    Tick { now: Instant, grace: Duration },
}

impl StopPlan {
    /// A stop asked for at `at`.
    pub const fn ask(reason: StopReason, at: Instant) -> Self {
        Self::Asked { reason, at }
    }

    pub const fn reason(&self) -> StopReason {
        match *self {
            Self::Asked { reason, .. }
            | Self::PoliteSent { reason, .. }
            | Self::HardSent { reason, .. }
            | Self::Unkillable { reason } => reason,
        }
    }

    /// The one move function. A move the table does not list is `Illegal`.
    pub fn advance(self, event: StopEvent) -> Result<Self, Illegal> {
        let illegal = || Illegal::new(self.name(), event.name());
        match (self, event) {
            (Self::Asked { reason, at }, StopEvent::Sent(sent)) => match sent {
                StopSent::Sent(step) if step != reason.first() => Err(illegal()),
                StopSent::Sent(StopStep::Polite) => Ok(Self::PoliteSent { reason, at }),
                StopSent::Sent(StopStep::Hard) => Ok(Self::HardSent { reason, at }),
                StopSent::Unavailable {
                    step: StopStep::Polite,
                    ..
                } if reason.first() == StopStep::Polite => Ok(Self::HardSent { reason, at }),
                StopSent::Unavailable { .. } => Err(illegal()),
            },
            (Self::PoliteSent { reason, at }, StopEvent::Tick { now, grace }) => {
                Ok(if now.saturating_duration_since(at) > grace {
                    Self::HardSent { reason, at: now }
                } else {
                    self
                })
            }
            (Self::HardSent { reason, at }, StopEvent::Tick { now, grace }) => {
                Ok(if now.saturating_duration_since(at) > grace * 2 {
                    Self::Unkillable { reason }
                } else {
                    self
                })
            }
            _ => Err(illegal()),
        }
    }

    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::Asked { .. } => "asked",
            Self::PoliteSent { .. } => "polite-sent",
            Self::HardSent { .. } => "hard-sent",
            Self::Unkillable { .. } => "unkillable",
        }
    }
}

impl StopEvent {
    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::Sent(_) => "sent",
            Self::Tick { .. } => "tick",
        }
    }
}

#[cfg(test)]
mod tests;
