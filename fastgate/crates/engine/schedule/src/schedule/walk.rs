//! One pass over the waiters in order: each gets the room left after the runs before it, and a
//! waiter that cannot start may hold back those after it.

use super::{Live, Reason, Verdict, Waiter};
use super::{charges::Charges, room::Room};
use crate::model::{CgroupMemory, LockMode, Ticket};
use fastgate_base::RunId;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// For each cgroup a waiter names, what the running leases under it count against its limit beside
/// its use: their grants, or what they use when that is more. What the slice of one holds inside the
/// cgroup is part of that use, so only the rest of its grant counts.
pub(super) fn spent_under(leases: &[Live], waiters: &[Waiter]) -> BTreeMap<PathBuf, Charges> {
    let mut spent = BTreeMap::new();
    for b in waiters.iter().flat_map(|w| &w.bounds) {
        if spent.contains_key(&b.dir) {
            continue;
        }
        let under = |l: &&Live| l.lease.ticket.bounds.contains(&b.dir) || l.is_inside(&b.dir);
        let charges = leases
            .iter()
            .filter(|l| super::machine_charge(&l.lease.ticket, leases))
            .filter(under)
            .fold(Charges::default(), |mut spent, live| {
                let used = live.used_inside(&b.dir);
                spent.take_used(&live.lease.ticket, live.charged(), used);
                spent
            });
        spent.insert(b.dir.clone(), charges);
    }
    spent
}

/// The state of one pass over the order.
#[derive(Clone)]
pub(super) struct Walk<'a> {
    pub room: Room,
    /// Earlier offers in this pass are charged already but have no live lease yet.
    pub planned: Vec<(u32, u64)>,
    /// The first starved run that cannot start until shared room frees up.
    pub ahead: Option<RunId>,
    /// The first starved run that waits for room below each memory limit. It holds back only the
    /// runs below the same one.
    pub ahead_below: BTreeMap<PathBuf, RunId>,
    /// Whether an earlier run waits for memory, so a run granted after it passes it.
    pub passing: bool,
    /// Whether the waiter just decided on may start before the ones behind it, though it waits.
    pub starts_first: bool,
    /// What each waiter's cgroup has spent: the leases under it, then the grants of this pass.
    pub spent: BTreeMap<PathBuf, Charges>,
    /// Each lock the waiters ask for, with when each asked, its run and its mode.
    pub claims: std::rc::Rc<BTreeMap<String, Vec<Claim>>>,
    pub child_rooms: &'a BTreeMap<crate::model::Registration, Result<u64, String>>,
}

/// What the pass knows about one waiter beside its own ticket.
pub(super) struct Pass<'a> {
    pub reserve: crate::model::Kept,
    pub starved: bool,
    /// How long it has been in the queue.
    pub waited_ms: u64,
    pub place: usize,
    pub leases: &'a [Live],
    /// The waiters after it, with the budget each plans on.
    pub behind: Vec<(&'a Waiter, crate::model::Budget)>,
}

/// One waiter's claim on a lock: its registration order, run ID, and mode.
pub(super) struct Claim {
    seq: u64,
    run: RunId,
    mode: LockMode,
}

/// Each lock the waiters ask for, with when each asked, its run and its mode.
pub(super) fn claims(waiters: &[Waiter]) -> BTreeMap<String, Vec<Claim>> {
    let mut out: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for t in waiters.iter().map(|w| &w.ticket) {
        for (name, mode) in &t.ask.locks {
            out.entry(name.clone()).or_default().push(Claim {
                seq: t.seq,
                run: t.run.clone(),
                mode: *mode,
            });
        }
    }
    out
}

impl Walk<'_> {
    pub(super) fn decide(&mut self, w: &Waiter, pass: &Pass<'_>) -> Verdict {
        let (starved, place) = (pass.starved, pass.place);
        let t = &w.ticket;
        let check = self.check(w).and_then(|offered| {
            let width = self.shared(w, offered, &pass.behind);
            let short = self
                .too_few(t, width.threads, pass)
                .or_else(|| self.below_floor(w, offered, pass.leases));
            match short {
                Some(reason) if !starved => Err(reason),
                _ => Ok(width),
            }
        });
        match check {
            Ok(width) => {
                let threads = width.threads;
                let memory = self.grant_memory(w, threads, width.kept);
                self.start(w, threads, memory);
                if t.parent.is_none()
                    && threads > 0
                    && let Some(ms) = super::share::usual(t, threads)
                {
                    self.planned.push((threads, ms));
                }
                Verdict::Granted {
                    threads,
                    memory,
                    reserve: pass.reserve,
                }
            }
            Err(reason) => {
                if let Some(offered) = self.may_start_first(w, &reason, pass) {
                    let width = self.shared(w, offered, &pass.behind);
                    let memory = self.grant_memory(w, width.threads, width.kept);
                    self.start(w, width.threads, memory);
                    self.starts_first = true;
                }
                if !super::nested_claim(t) {
                    self.waits(w, starved, &reason);
                }
                Verdict::Waits { reason, place }
            }
        }
    }

    /// Takes what `w` is granted out of the room this pass has left.
    pub(super) fn start(&mut self, w: &Waiter, threads: u32, memory: u64) {
        self.room.take(&w.ticket, threads, memory, true);
        if w.ticket.allocation_parent().is_none() {
            for b in &w.bounds {
                let charge = self.spent.entry(b.dir.clone()).or_default();
                charge.take(&w.ticket, memory);
            }
        }
    }

    /// The memory `w` gets with `threads`, leaving `kept` for the runs that start with it. A run
    /// that passes an earlier one which waits for memory takes no more than it asked for, because the rest is what the earlier one waits for.
    fn grant_memory(&self, w: &Waiter, threads: u32, kept: u64) -> u64 {
        if self.passing {
            return self.settled(w);
        }
        self.room.grown(&w.ticket, threads, self.bound(w), kept)
    }

    /// The least room a cgroup above `w` leaves, after what is spent under it. One that cannot be
    /// read leaves none.
    pub(super) fn bound(&self, w: &Waiter) -> Option<u64> {
        let rooms = w.bounds.iter().map(|b| {
            let spent = self.spent.get(&b.dir).map_or(0, |s| s.other(&w.ticket));
            let room = b.read.as_ref().map_or(0, CgroupMemory::room);
            room.saturating_sub(spent)
        });
        rooms.min()
    }

    /// The memory `w` starts with at least, by what the machine and every cgroup above it leave.
    pub(super) fn settled(&self, w: &Waiter) -> u64 {
        self.room.settled(&w.ticket, self.bound(w))
    }

    /// The room that the cgroups above `w` leave once every run of fastgate below them has ended. What
    /// a run without a slice holds there cannot be told from what other programs hold.
    fn freed(&self, w: &Waiter) -> u64 {
        let rooms = w.bounds.iter().map(|b| {
            let own = self.spent.get(&b.dir).map_or(0, Charges::used);
            let room = b.read.as_ref().map_or(0, CgroupMemory::room);
            room.saturating_add(own)
        });
        rooms.min().unwrap_or(u64::MAX)
    }

    /// Keep the oldest blocked run's place when letting newer work start would starve it.
    fn waits(&mut self, w: &Waiter, starved: bool, reason: &Reason) {
        let t = &w.ticket;
        self.passing |= matches!(reason, Reason::Memory { .. } | Reason::Floor { .. });
        if starved && self.ahead.is_none() && shared(reason) && self.room.could_start_freed(t) {
            self.ahead = Some(t.run.clone());
        }
        if let Reason::Cgroup { dir, need, .. } = reason
            && starved
            && self.freed(w) >= *need
            && self.room.could_start_freed(t)
        {
            let first = self.ahead_below.entry(dir.clone());
            first.or_insert_with(|| t.run.clone());
        }
        if starved
            && self.room.attainable(t)
            && !matches!(
                reason,
                Reason::BehindLock { .. } | Reason::BehindAlone { .. }
            )
        {
            self.room.hold_slots(t);
            self.room.hold_share(t);
        }
    }

    pub(super) fn check(&self, w: &Waiter) -> Result<u32, Reason> {
        let t = &w.ticket;
        // The nested pass sees live grants and the claims granted earlier in that pass.
        // An outside waiter owns nothing until the parent and its children can finish.
        if let Some(parent) = t.allocation_parent() {
            return self.check_child(w, parent);
        }
        if t.supplemental_parent().is_some() {
            return self.room.fits(t, None);
        }
        let below = bounds(w, &self.spent, self.settled(w));
        // The whole machine can leave less than a limit above the run. Then `fits` says so, because
        // room below that limit alone would not start it.
        let left = u64::try_from(self.room.available_to(t)).unwrap_or(0);
        if !matches!(below, Err(Reason::Cgroup { room, .. }) if left < room) {
            below.clone()?;
        }
        self.lock_order(t)?;
        let threads = self.room.fits(t, self.bound(w))?;
        below?;
        let below = || w.bounds.iter().find_map(|b| self.ahead_below.get(&b.dir));
        if let Some(run) = self.ahead.as_ref().or_else(below) {
            return Err(Reason::BehindStarved { run: run.clone() });
        }
        Ok(threads)
    }

    fn check_child(&self, w: &Waiter, parent: &crate::model::Registration) -> Result<u32, Reason> {
        bounds(w, &BTreeMap::new(), w.ticket.ask.memory)?;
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
            let earlier = self.claims.get(name).into_iter().flatten().find(|claim| {
                (claim.seq, &claim.run) < t.arrival()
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
}

/// Whether every cgroup above the waiter has room for `need`, after what is spent under it.
fn bounds(w: &Waiter, spent: &BTreeMap<PathBuf, Charges>, need: u64) -> Result<(), Reason> {
    for b in w.bounds.iter().filter(|_| need > 0) {
        let m = b
            .read
            .as_ref()
            .map_err(|why| Reason::Unprobed { why: why.clone() })?;
        let charged = spent.get(&b.dir).map_or(0, |s| s.other(&w.ticket));
        let room = m.room().saturating_sub(charged);
        if room < need {
            return Err(Reason::Cgroup {
                dir: b.dir.clone(),
                need,
                room,
            });
        }
    }
    Ok(())
}

/// Whether `reason` is room every run shares, so a starved run waiting on it holds back the
/// runs after it. Its project's share, a slot or a lock are not: holding others back would free none
/// of them for it. Nor is the room below a memory limit, which only the runs below it share.
pub(super) fn shared(reason: &Reason) -> bool {
    matches!(
        reason,
        Reason::Threads { .. }
            | Reason::Narrow { .. }
            | Reason::Memory { .. }
            | Reason::Floor { .. }
            | Reason::RunsAlone
    )
}
