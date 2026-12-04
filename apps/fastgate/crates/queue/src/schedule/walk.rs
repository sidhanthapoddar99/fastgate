//! One pass over the waiters in order: each gets the room left after the runs before it, and a
//! waiter that cannot start may hold back those after it.

use super::room::Room;
use super::{Live, Reason, Verdict, Waiter};
use crate::model::{Budget, Class, LockMode, Priority, RunId, Ticket};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Default, Clone, Copy)]
pub(super) struct CgroupCharges {
    /// Live leases' recorded grants, independent of current page charges and speculative grants.
    committed: u64,
    /// Measured live charges and the grants offered earlier in this pass.
    reserved: u64,
}

/// For each cgroup a waiter names, what the running leases under it count against its limit.
pub(super) fn spent_under(leases: &[Live], waiters: &[Waiter]) -> BTreeMap<PathBuf, CgroupCharges> {
    let mut spent = BTreeMap::new();
    for b in waiters.iter().flat_map(|w| &w.bounds) {
        if spent.contains_key(&b.dir) {
            continue;
        }
        let under = |l: &&Live| {
            l.lease.ticket.bounds.contains(&b.dir)
                || l.slice.as_deref().is_some_and(|s| s.starts_with(&b.dir))
        };
        let charges = leases
            .iter()
            .filter(|l| super::machine_charge(&l.lease.ticket, leases))
            .filter(under)
            .fold(CgroupCharges::default(), |charges, live| CgroupCharges {
                committed: charges.committed.saturating_add(live.lease.grant.memory),
                reserved: charges.reserved.saturating_add(live.charged()),
            });
        spent.insert(b.dir.clone(), charges);
    }
    spent
}

/// The state of one pass over the order.
pub(super) struct Walk<'a> {
    pub room: Room,
    /// The first starved run or landing gate that did not fit for lack of room every run shares:
    /// after it, only the edit lane passes if it does not need the machine to itself.
    pub ahead: Option<Ahead>,
    /// What each waiter's cgroup has spent: the leases under it, then the grants of this pass.
    pub spent: BTreeMap<PathBuf, CgroupCharges>,
    /// Each lock the waiters ask for, with when each asked, its run and its mode.
    pub claims: BTreeMap<String, Vec<Claim>>,
    pub child_rooms: &'a BTreeMap<crate::model::Registration, Result<u64, String>>,
}

/// The run the lane passes, and the slots and locks it asks for, which no run passing it takes.
pub(super) struct Ahead {
    run: RunId,
    landing: bool,
    blocks_edit_lane: bool,
    slots: Vec<String>,
    locks: Vec<String>,
}

impl Ahead {
    fn reserves(&self, ticket: &Ticket) -> bool {
        (self.blocks_edit_lane && !ticket.ask.claims_only())
            || ticket.ask.slots.keys().any(|n| self.slots.contains(n))
            || ticket.ask.locks.keys().any(|n| self.locks.contains(n))
    }
}

/// One waiter's claim on a lock: its registration order, run ID, and mode.
pub(super) struct Claim {
    arrival: (u64, u64),
    run: RunId,
    mode: LockMode,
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
            });
        }
    }
    out
}

fn lock_arrival(t: &Ticket) -> (u64, u64) {
    let (seq, time, _) = t.arrival();
    (seq, time)
}

impl Walk<'_> {
    pub fn decide(&mut self, w: &Waiter, starved: bool, place: usize) -> Verdict {
        self.finish(w, place, self.check(w), Some(starved))
    }

    pub(super) fn decide_funded(&mut self, w: &Waiter, place: usize) -> Verdict {
        // The funded locks already belong to this generation. Other live grants still bind.
        let result = if let Some(parent) = w.ticket.allocation_parent() {
            self.check_child(w, parent)
        } else {
            bounds(w, &self.spent).and_then(|()| self.room.fits(&w.ticket))
        };
        self.finish(w, place, result, None)
    }

    fn finish(
        &mut self,
        w: &Waiter,
        place: usize,
        check: Result<u32, Reason>,
        ordinary_reservation: Option<bool>,
    ) -> Verdict {
        let t = &w.ticket;
        match check {
            Ok(threads) => {
                self.room.take(t, threads, t.ask.memory, true);
                if t.allocation_parent().is_none() {
                    for b in &w.bounds {
                        let charge = self.spent.entry(b.dir.clone()).or_default();
                        charge.reserved = charge.reserved.saturating_add(t.ask.memory);
                    }
                }
                Verdict::Granted {
                    threads,
                    memory: t.ask.memory,
                }
            }
            Err(reason) => {
                if let Some(starved) = ordinary_reservation
                    && !super::nested_claim(t)
                {
                    self.waits(t, starved, &reason);
                }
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
            self.room.hold_slots(t);
        }
    }

    fn reservation(&self, t: &Ticket, starved: bool, reason: &Reason) -> Option<Ahead> {
        let landing = t.who.priority == Priority::Landing;
        ((starved || landing)
            && self.ahead.is_none()
            && shared(reason)
            && self.room.could_start_freed(t))
        .then(|| Ahead {
            run: t.run.clone(),
            landing: landing && !starved,
            blocks_edit_lane: t.ask.alone
                || (starved
                    && (t.who.class == Class::Edit || matches!(reason, Reason::Floor { .. }))),
            slots: t.ask.slots.keys().cloned().collect(),
            locks: t.ask.locks.keys().cloned().collect(),
        })
    }

    /// A tentative half-lane wait can reserve resources that prevent a peer from using that
    /// lane. In that case recompute the split with those peers removed before committing it.
    pub(super) fn share_edit_lane<'a>(
        &mut self,
        w: &Waiter,
        starved: bool,
        edits: impl Iterator<Item = (&'a Waiter, Budget)>,
    ) {
        let t = &w.ticket;
        if starved && t.who.class == Class::Edit {
            self.room.set_edit_waiting(std::iter::once(t));
            return;
        }
        let compatible: Vec<_> = edits
            .filter(|(edit, budget)| {
                let peer = &edit.ticket;
                self.eligible_edit(edit, *budget, self.ahead.as_ref())
                    && (peer.run == t.run || can_share_claims(&self.room, t, peer))
            })
            .collect();
        self.room
            .set_edit_waiting(compatible.iter().map(|(edit, _)| &edit.ticket));
        if t.who.class == Class::Edit
            && let Err(reason) = self.check(w)
            && let Some(reservation) = self.reservation(t, starved, &reason)
        {
            let in_lane: Vec<_> = compatible
                .into_iter()
                .filter(|(peer, budget)| {
                    peer.ticket.run == t.run
                        || self.eligible_edit(peer, *budget, Some(&reservation))
                })
                .map(|(peer, _)| &peer.ticket)
                .collect();
            self.room.set_edit_waiting(in_lane.into_iter());
        }
    }

    fn check(&self, w: &Waiter) -> Result<u32, Reason> {
        let t = &w.ticket;
        // The nested pass sees live grants and the claims granted earlier in that pass.
        // An outside waiter owns nothing until the parent and its children can finish.
        if let Some(parent) = t.allocation_parent() {
            return self.check_child(w, parent);
        }
        if t.supplemental_parent().is_some() {
            return self.room.fits(t);
        }
        bounds(w, &self.spent)?;
        self.lock_order(t)?;
        let threads = self.room.fits(t)?;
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
        match self.room.in_lane(t, threads) {
            Some(lane) if !ahead.reserves(t) => Ok(lane),
            _ => Err(behind()),
        }
    }

    fn check_child(&self, w: &Waiter, parent: &crate::model::Registration) -> Result<u32, Reason> {
        bounds(w, &BTreeMap::new())?;
        let hard_max = w
            .bounds
            .iter()
            .filter_map(|bound| bound.read.as_ref().ok().map(|m| m.max))
            .min()
            .unwrap_or(u64::MAX);
        let available = match self.child_rooms.get(parent) {
            Some(Ok(room)) => hard_max.min(*room),
            Some(Err(why)) => return Err(Reason::Unprobed { why: why.clone() }),
            None => hard_max,
        };
        self.room.fit_child(&w.ticket, parent, available)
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
    fn eligible_edit(&self, w: &Waiter, budget: Budget, ahead: Option<&Ahead>) -> bool {
        if bounds(w, &self.spent).is_err() || self.lock_order(&w.ticket).is_err() {
            return false;
        }
        let t = &w.ticket;
        let mut room = self.room.clone();
        room.set_budget(budget);
        t.parent.is_none()
            && !t.ask.claims_only()
            && room.fits_before_sharing(t).is_ok_and(|threads| {
                ahead.is_none_or(|ahead| !ahead.reserves(t) && room.in_lane(t, threads).is_some())
            })
    }
}

/// Whether every cgroup above the waiter has room for its ask, after what is spent under it.
fn bounds(w: &Waiter, spent: &BTreeMap<PathBuf, CgroupCharges>) -> Result<(), Reason> {
    let need = w.ticket.ask.memory;
    for b in w.bounds.iter().filter(|_| need > 0) {
        let m = b
            .read
            .as_ref()
            .map_err(|why| Reason::Unprobed { why: why.clone() })?;
        let charges = spent.get(&b.dir).copied().unwrap_or_default();
        let room = m.room().saturating_sub(charges.reserved);
        if room < need {
            return Err(Reason::Cgroup {
                dir: b.dir.clone(),
                need,
                room,
                limit: m.max,
                reserved: charges.reserved,
                committed: charges.committed,
            });
        }
    }
    Ok(())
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
