//! The fewest threads a long suite starts on.
//!
//! A lease keeps its width from start to end, and every runner reads that width once, so a suite
//! started on one thread runs on one thread to its end, even after every other run has ended. The
//! threads it lacks are often held only for a moment: runs that start together do their own
//! start-up work outside any lease, and that reads as load outside fastgate for a second or two.
//! So a long suite offered fewer threads than its floor waits for its settle time, then starts on
//! what it is offered. Waiting longer for a lease that ends soon is `too_few`'s rule, which runs
//! first.

use super::share::LONG_MS;
use super::{Reason, walk::Walk};
use crate::model::{Class, Ticket};

/// The floor is this part of the most threads the suite could hold with nothing else running...
const FLOOR_PART: u32 = 4;
/// ...and never fewer than this many threads.
const FLOOR_LEAST: u32 = 2;
/// The settle time is this part of the suite's best recorded wall time...
const SETTLE_PART: u64 = 20;
/// ...within these bounds. A suite nothing has measured settles for the least.
const SETTLE_LEAST_MS: u64 = 1_000;
const SETTLE_MOST_MS: u64 = 10_000;

/// How long a suite the floor holds waits for it, or `None` when the floor leaves `t` alone: a
/// run that is no suite of its own, has a fixed width, is known to end within [`LONG_MS`], or was
/// measured but has no pace, because it must start before it could wait for a better width. A
/// suite nothing has measured may be long, so the floor holds it.
fn settle_ms(t: &Ticket) -> Option<u64> {
    let suite = t.who.class == Class::Suite
        && t.ask.threads_max > t.ask.threads_min
        && !t.ask.alone
        && t.parent.is_none();
    if !suite {
        return None;
    }
    match (t.pace, t.expected_ms) {
        (None, None) => Some(SETTLE_LEAST_MS),
        (None, Some(_)) => None,
        (Some(pace), expected) => {
            let best = expected.map_or(pace.wall_ms, |ms| ms.min(pace.wall_ms));
            (best >= LONG_MS).then(|| (best / SETTLE_PART).clamp(SETTLE_LEAST_MS, SETTLE_MOST_MS))
        }
    }
}

impl Walk<'_> {
    /// The fewest threads `t` starts on when it is a long suite: a part of the most it could hold
    /// with nothing else running, and never more than that most.
    pub(super) fn floor(&self, t: &Ticket) -> u32 {
        let most = self.room.reachable(t);
        FLOOR_LEAST.max(most / FLOOR_PART).min(most)
    }

    /// Why `t`, offered `offered` threads after waiting `waited_ms`, waits for its floor instead.
    /// The floor is never more than `t` could hold with nothing else running, so a run alone on an
    /// idle machine never waits for it.
    pub(super) fn below_floor(&self, t: &Ticket, offered: u32, waited_ms: u64) -> Option<Reason> {
        let settle = settle_ms(t)?;
        let floor = self.floor(t);
        (offered < floor && waited_ms < settle).then_some(Reason::Threads {
            need: floor,
            free: offered,
        })
    }
}
