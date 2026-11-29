//! One pass over the waiters in order: each gets the room left after the runs before it, and a
//! waiter that cannot start may hold back those after it.

use super::room::Room;
use super::{Live, Reason, Verdict, Waiter};
use crate::model::{Budget, LockMode, Priority, Registration, RunId, Ticket};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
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
            .map(Live::charged)
            .fold(0_u64, u64::saturating_add);
        spent.insert(b.dir.clone(), sum);
    }
    spent
}

/// The state of one pass over the order.
pub(super) struct Walk {
    pub room: Room,
    /// The first starved run or landing gate that did not fit for lack of room every run shares:
    /// after it, only the edit lane passes.
    pub ahead: Option<Ahead>,
    /// What each waiter's cgroup has spent: the leases under it, then the grants of this pass.
    pub spent: BTreeMap<PathBuf, u64>,
    /// Each lock the waiters ask for, with when each asked, its run and its mode.
    pub claims: BTreeMap<String, Vec<Claim>>,
    /// Slots promised by this pass to waiters that did not receive a grant.
    pub reserved_slots: Vec<Ticket>,
    /// Waiters that cannot fit beside the live grants, before this pass promises anything.
    pub deferred: BTreeSet<RunId>,
}

/// The run the lane passes, and the slots and locks it asks for, which no run passing it takes.
pub(super) struct Ahead {
    run: RunId,
    landing: bool,
    slots: Vec<String>,
    locks: Vec<String>,
}

impl Ahead {
    fn reserves(&self, ticket: &Ticket) -> bool {
        ticket.ask.slots.keys().any(|n| self.slots.contains(n))
            || ticket.ask.locks.keys().any(|n| self.locks.contains(n))
    }
}

/// One waiter's claim on a lock: its registration order, run ID, and mode.
pub(super) struct Claim {
    arrival: (u64, u64),
    run: RunId,
    mode: LockMode,
    parent: Option<Registration>,
}

/// Each lock the unheld waiters ask for, with when each asked, its run and its mode.
pub(super) fn claims(waiters: &[Waiter]) -> BTreeMap<String, Vec<Claim>> {
    let mut out: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for t in waiters
        .iter()
        .filter(|w| w.held.is_none())
        .map(|w| &w.ticket)
    {
        for (name, mode) in &t.ask.locks {
            out.entry(name.clone()).or_default().push(Claim {
                arrival: lock_arrival(t),
                run: t.run.clone(),
                mode: *mode,
                parent: t.parent.clone(),
            });
        }
    }
    out
}

fn lock_arrival(t: &Ticket) -> (u64, u64) {
    let (seq, time, _) = t.arrival();
    (seq, time)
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
                self.waits(t, starved, &reason);
                Verdict::Waits { reason, place }
            }
        }
    }

    /// Notes what a waiter that cannot start keeps from the runs after it: its slots when it is
    /// starved, and the lane rule when it is starved or a landing gate and shared room stops it.
    /// Its locks it keeps by arriving first, which [`Walk::lock_order`] checks.
    fn waits(&mut self, t: &Ticket, starved: bool, reason: &Reason) {
        if let Some(reservation) = self.reservation(t, starved, reason) {
            self.ahead = Some(reservation);
        }
        if starved
            && self.room.attainable(t)
            && !matches!(
                reason,
                Reason::BehindLock { .. } | Reason::BehindAlone { .. }
            )
        {
            self.reserved_slots.push(t.clone());
        }
    }

    fn reservation(&self, t: &Ticket, starved: bool, reason: &Reason) -> Option<Ahead> {
        let landing = t.who.priority == Priority::Landing;
        ((starved || landing)
            && self.ahead.is_none()
            && shared(reason)
            && self.room_for(t).could_start_freed(t))
        .then(|| Ahead {
            run: t.run.clone(),
            landing: landing && !starved,
            slots: t.ask.slots.keys().cloned().collect(),
            locks: t.ask.locks.keys().cloned().collect(),
        })
    }

    /// A tentative half-lane wait can reserve resources that prevent a peer from using that
    /// lane. In that case recompute the split with those peers removed before committing it.
    pub(super) fn share_edit_lane(&mut self, w: &Waiter, starved: bool, edits: &[&Ticket]) {
        let t = &w.ticket;
        let room = self.room_for(t);
        let compatible: Vec<_> = edits
            .iter()
            .copied()
            .filter(|peer| peer.run == t.run || can_share_claims(&room, t, peer))
            .collect();
        self.room.set_edit_waiting(compatible.iter().copied());
        if t.who.class == crate::model::Class::Edit
            && let Err(reason) = self.check(w)
            && let Some(reservation) = self.reservation(t, starved, &reason)
        {
            self.room.set_edit_waiting(
                compatible
                    .into_iter()
                    .filter(|peer| peer.run == t.run || !reservation.reserves(peer)),
            );
        }
    }

    fn check(&self, w: &Waiter) -> Result<u32, Reason> {
        let t = &w.ticket;
        self.bounds(w)?;
        self.lock_order(t)?;
        let room = self.room_for(t);
        let threads = room.fits(t)?;
        if t.parent.is_some() && t.ask.claims_only() {
            return Ok(threads);
        }
        let Some(ahead) = &self.ahead else {
            return Ok(threads);
        };
        let behind = || match ahead.landing {
            true => Reason::BehindLanding {
                run: ahead.run.clone(),
            },
            false => Reason::BehindStarved {
                run: ahead.run.clone(),
            },
        };
        match room.in_lane(t, threads) {
            Some(lane) if !ahead.reserves(t) => Ok(lane),
            _ => Err(behind()),
        }
    }

    /// Whether a run that asked earlier waits for a lock `t` asks for in a mode that conflicts:
    /// conflicting claims go in the order they arrived, whatever the class, and readers pass
    /// readers.
    fn lock_order(&self, t: &Ticket) -> Result<(), Reason> {
        for (name, mode) in &t.ask.locks {
            let me = (lock_arrival(t), &t.run);
            let earlier = self.claims.get(name).into_iter().flatten().find(|claim| {
                (claim.arrival, &claim.run) < me
                    && (claim.mode == LockMode::Exclusive || *mode == LockMode::Exclusive)
                    && !self.dependent_reservation(t, &claim.run, claim.parent.as_ref())
            });
            if let Some(claim) = earlier {
                return Err(Reason::BehindLock {
                    name: name.clone(),
                    run: claim.run.clone(),
                });
            }
        }
        Ok(())
    }

    /// Reserve a lane share only for a peer that can use it under its own limits.
    pub(super) fn eligible_edit(&self, w: &Waiter, budget: Budget) -> bool {
        if self.bounds(w).is_err() || self.lock_order(&w.ticket).is_err() {
            return false;
        }
        let t = &w.ticket;
        let mut room = self.room_for(t).into_owned();
        room.set_budget(budget);
        !t.ask.claims_only()
            && room.fits_before_sharing(t).is_ok_and(|threads| {
                self.ahead
                    .as_ref()
                    .is_none_or(|ahead| !ahead.reserves(t) && room.in_lane(t, threads).is_some())
            })
    }

    pub(super) fn blocked_by_live(&self, w: &Waiter, budget: Budget) -> bool {
        let mut live = self.room.clone();
        live.set_budget(budget);
        self.bounds(w).is_err() || live.fits_before_sharing(&w.ticket).is_err()
    }

    /// An already admitted run may progress past outside waiters whose promise cannot turn
    /// into a grant beside the live runs. Actual and projected grants stay in `room`.
    fn dependent_reservation(
        &self,
        t: &Ticket,
        run: &RunId,
        parent: Option<&Registration>,
    ) -> bool {
        t.ask.claims_only()
            && t.parent.is_some()
            && t.parent.as_ref() != parent
            && self.deferred.contains(run)
    }

    fn room_for(&self, t: &Ticket) -> Cow<'_, Room> {
        let mut room = Cow::Borrowed(&self.room);
        for pending in &self.reserved_slots {
            if !self.dependent_reservation(t, &pending.run, pending.parent.as_ref()) {
                room.to_mut().hold_slots(pending);
            }
        }
        room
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

fn can_share_claims(room: &Room, first: &Ticket, second: &Ticket) -> bool {
    room.slots_can_share(first, second)
        && first.ask.locks.iter().all(|(name, mode)| {
            second
                .ask
                .locks
                .get(name)
                .is_none_or(|other| *mode == LockMode::Shared && *other == LockMode::Shared)
        })
}

/// Whether `reason` is room every run shares, so a starved run waiting on it holds back the
/// runs after it. Its own cgroup, its project's share, a slot or a lock are not: holding others
/// back would free none of them for it.
pub(super) fn shared(reason: &Reason) -> bool {
    matches!(
        reason,
        Reason::Threads { .. } | Reason::Memory { .. } | Reason::Floor { .. } | Reason::RunsAlone
    )
}
