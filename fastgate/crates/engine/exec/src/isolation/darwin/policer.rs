//! The memory budget of a tree no kernel caps. The policer sums the members' sampled footprints;
//! on the first sample over the budget it picks the target unit with the largest footprint, and
//! the unit is stopped hard at once, so the overshoot is at most one sample interval and the kill
//! time. A killed unit's report says it was killed by fastgate, never that a cap held it.

use crate::isolation::phase::Illegal;
use std::time::Instant;

/// Which unit a policer kills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Victim {
    /// The target unit at this index of the sample.
    Target(usize),
    /// The whole lease, when no target unit holds the footprint.
    Lease,
}

/// One sample: the budget, the footprint of each target unit still running, and the total over
/// every member, which can hold more than the targets, such as the coordinator's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample<'a> {
    pub at: Instant,
    pub budget: u64,
    pub total: u64,
    /// Each target unit's footprint, or `None` for a unit that has retired.
    pub targets: &'a [Option<u64>],
}

impl Sample<'_> {
    fn over(&self) -> bool {
        self.total > self.budget
    }
}

/// Where a policer stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policer {
    Watching,
    /// A sample went over the budget, and `victim` is to be killed.
    Over {
        at: Instant,
        victim: Victim,
        sampled: u64,
    },
    /// The hard stop went to `victim`; its retirement is awaited.
    Killing {
        victim: Victim,
        sampled: u64,
    },
    /// The lease is ending; nothing more is policed.
    Done,
}

/// What moves a policer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicerEvent<'a> {
    Sample(Sample<'a>),
    /// The hard stop went to the victim.
    StopSent,
    /// The victim retired; the sample was taken after.
    VictimRetired(Sample<'a>),
    LeaseEnding,
}

/// The unit with the largest footprint in `targets`; the first one on a tie. The lease when no
/// target unit holds any.
pub fn victim(targets: &[Option<u64>]) -> Victim {
    let mut best: Option<(usize, u64)> = None;
    for (index, footprint) in targets.iter().enumerate() {
        if let Some(footprint) = *footprint
            && footprint > 0
            && best.is_none_or(|(_, most)| footprint > most)
        {
            best = Some((index, footprint));
        }
    }
    best.map_or(Victim::Lease, |(index, _)| Victim::Target(index))
}

impl Policer {
    /// The one move function. A move the table does not list is `Illegal`.
    pub fn advance(self, event: PolicerEvent<'_>) -> Result<Self, Illegal> {
        let illegal = || Illegal::new(self.name(), event.name());
        match (self, event) {
            (_, PolicerEvent::LeaseEnding) => Ok(Self::Done),
            (Self::Done, PolicerEvent::Sample(_)) => Ok(Self::Done),
            (Self::Watching, PolicerEvent::Sample(sample)) => Ok(if sample.over() {
                Self::over(&sample)
            } else {
                Self::Watching
            }),
            // A sample taken before the stop went out, or while it is awaited, changes nothing:
            // the victim is already chosen.
            (Self::Over { .. } | Self::Killing { .. }, PolicerEvent::Sample(_)) => Ok(self),
            (
                Self::Over {
                    victim, sampled, ..
                },
                PolicerEvent::StopSent,
            ) => Ok(Self::Killing { victim, sampled }),
            (Self::Killing { .. }, PolicerEvent::VictimRetired(sample)) => Ok(if sample.over() {
                Self::over(&sample)
            } else {
                Self::Watching
            }),
            _ => Err(illegal()),
        }
    }

    fn over(sample: &Sample<'_>) -> Self {
        Self::Over {
            at: sample.at,
            victim: victim(sample.targets),
            sampled: sample.total,
        }
    }

    const fn name(&self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::Over { .. } => "over",
            Self::Killing { .. } => "killing",
            Self::Done => "done",
        }
    }
}

impl PolicerEvent<'_> {
    const fn name(&self) -> &'static str {
        match self {
            Self::Sample(_) => "sample",
            Self::StopSent => "stop-sent",
            Self::VictimRetired(_) => "victim-retired",
            Self::LeaseEnding => "lease-ending",
        }
    }
}

#[cfg(test)]
mod tests;
