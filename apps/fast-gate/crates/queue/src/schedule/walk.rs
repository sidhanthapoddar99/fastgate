//! One pass over the waiters in order: each gets the room left after the runs before it, and a
//! waiter that cannot start may hold back those after it.

use super::room::Room;
use super::{Live, Reason, Verdict, Waiter};
use crate::model::RunId;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// For each cgroup a waiter names, what the running leases under it count against its limit.
pub(super) fn spent_under(leases: &[Live], waiters: &[Waiter]) -> BTreeMap<PathBuf, u64> {
    let mut spent = BTreeMap::new();
    for b in waiters.iter().flat_map(|w| &w.bounds) {
        if spent.contains_key(&b.dir) {
            continue;
        }
        let under = |l: &&Live| {
            l.lease.ticket.bounds.contains(&b.dir)
                || l.slice.as_deref().is_some_and(|s| s.starts_with(&b.dir))
        };
        let sum = leases
            .iter()
            .filter(under)
            .map(|l| l.charged_under(&b.dir))
            .sum();
        spent.insert(b.dir.clone(), sum);
    }
    spent
}

/// The state of one pass over the order.
pub(super) struct Walk {
    pub room: Room,
    /// Each lock an earlier waiter waits on, with that waiter.
    pub locks: BTreeMap<String, RunId>,
    /// The first starved waiter that did not fit for lack of room every run shares.
    pub starved: Option<RunId>,
    /// What each waiter's cgroup has spent: the leases under it, then the grants of this pass.
    pub spent: BTreeMap<PathBuf, u64>,
}

impl Walk {
    pub fn decide(&mut self, w: &Waiter, starved: bool, place: usize) -> Verdict {
        let t = &w.ticket;
        match self.check(w) {
            Ok(threads) => {
                self.room.take(t, threads, t.ask.memory, true);
                for b in &w.bounds {
                    *self.spent.entry(b.dir.clone()).or_default() += t.ask.memory;
                }
                Verdict::Granted {
                    threads,
                    memory: t.ask.memory,
                }
            }
            Err(reason) => {
                if starved && self.starved.is_none() && shared(&reason) {
                    self.starved = Some(t.run.clone());
                }
                for name in t.ask.locks.keys() {
                    self.locks.entry(name.clone()).or_insert(t.run.clone());
                }
                Verdict::Waits { reason, place }
            }
        }
    }

    fn check(&self, w: &Waiter) -> Result<u32, Reason> {
        let t = &w.ticket;
        self.bounds(w)?;
        for name in t.ask.locks.keys() {
            if let Some(run) = self.locks.get(name) {
                let (name, run) = (name.clone(), run.clone());
                return Err(Reason::BehindLock { name, run });
            }
        }
        let threads = self.room.fits(t)?;
        match &self.starved {
            Some(run) if !self.room.fits_lane(t, threads) => {
                Err(Reason::BehindStarved { run: run.clone() })
            }
            _ => Ok(threads),
        }
    }

    /// Whether every cgroup above the waiter has room for its ask, after what is spent under it.
    fn bounds(&self, w: &Waiter) -> Result<(), Reason> {
        let need = w.ticket.ask.memory;
        for b in w.bounds.iter().filter(|_| need > 0) {
            let m = b
                .read
                .as_ref()
                .map_err(|why| Reason::Unprobed { why: why.clone() })?;
            let spent = self.spent.get(&b.dir).copied().unwrap_or(0);
            let room = m.room().saturating_sub(spent);
            if room < need {
                return Err(Reason::Cgroup { need, room });
            }
        }
        Ok(())
    }
}

/// Whether `reason` is room every run shares, so a starved run waiting on it holds back the
/// runs after it. Its own cgroup, its project's share, a slot or a lock are not: holding others
/// back would free none of them for it.
fn shared(reason: &Reason) -> bool {
    matches!(
        reason,
        Reason::Threads { .. } | Reason::Memory { .. } | Reason::Floor { .. }
    )
}
