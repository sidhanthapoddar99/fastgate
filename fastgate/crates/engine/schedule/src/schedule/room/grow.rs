//! How far a grant grows past its ask, from the room as it is before the grant is taken.

use super::{Room, as_i64};
use crate::model::Ticket;

/// Memory and threads that are free at one level: the machine, a project's share or a checkout's.
struct Free {
    memory: i64,
    threads: i64,
}

impl Free {
    /// What `threads` of the free threads may take of the free memory: their equal part.
    fn part(&self, threads: u32) -> u64 {
        let threads = u128::from(threads);
        let free = u128::try_from(self.threads)
            .unwrap_or(0)
            .max(threads)
            .max(1);
        let memory = u128::try_from(self.memory).unwrap_or(0);
        u64::try_from(memory * threads / free).unwrap_or(u64::MAX)
    }

    /// The most a run that asked for `asked` may get here: above its ask at most half of the free
    /// memory. A run keeps its grant until it ends, also when it has lent its threads, so a run
    /// that took all would leave the ones that borrow them nothing to start with.
    fn most(&self, asked: u64) -> u64 {
        let free = u64::try_from(self.memory).unwrap_or(0);
        asked.saturating_add(free / 2).min(free)
    }
}

impl Room {
    fn available_to(&self, t: &Ticket) -> i64 {
        self.memory
            .min(self.live.saturating_sub(self.floor))
            .saturating_add(as_i64(self.paid.covered(t)))
    }

    /// The memory `t` starts with at least: its ask, or what is free when that is at least three
    /// quarters of an ask fastgate sized itself. Such an ask can be the whole budget, and other
    /// programs always hold some of the memory of the machine or of a container, so the rest of it
    /// may never be free. `bound` is the least room a cgroup above the run leaves.
    pub(in crate::schedule) fn settled(&self, t: &Ticket, bound: Option<u64>) -> u64 {
        let asked = t.ask.memory;
        let Some(growth) = t.ask.grow.filter(|_| t.parent.is_none()) else {
            return asked;
        };
        // A shared service must always fit in full beside its runner.
        // Only a pool with an explicit process floor proves that at a lower grant.
        if !t.ask.shared_memory.is_empty() && growth.min_memory <= t.ask.external_minimum() {
            return asked;
        }
        let free = u64::try_from(self.available_to(t)).map(|free| bound.unwrap_or(free).min(free));
        match free {
            Ok(free) if free >= asked - asked / 4 => asked.min(free).max(growth.min_memory),
            _ => asked,
        }
    }

    /// The memory `t` gets with `threads`: what it asked for, or more when its ask may grow. Each
    /// granted thread brings its own memory, but at every level no more than its equal part of
    /// what is free there, so the threads that stay free keep memory for the next run. An ask that
    /// says what it is worth giving gets that on any number of threads. Neither takes more than
    /// `Free::most`. `bound` is the least room a cgroup above the run leaves, and `kept` what the runs that start with it need
    /// at least. A child keeps what it asked for, because its
    /// enclosing grant is what its peers share.
    pub(in crate::schedule) fn grown(
        &self,
        t: &Ticket,
        threads: u32,
        bound: Option<u64>,
        kept: u64,
    ) -> u64 {
        let asked = self.settled(t, bound);
        let Some(growth) = t.ask.grow.filter(|_| t.parent.is_none()) else {
            return asked;
        };
        let memory = self.available_to(t);
        let machine = Free {
            memory: bound.map_or(memory, |room| memory.min(as_i64(room))),
            threads: self.threads,
        };
        let project = self.projects.get(&t.who.project);
        let checkout = project.and_then(|p| p.checkouts.get(&t.who.worktree));
        let empty = super::Share::default();
        let shares = [
            (project.map(|p| &p.total), t.cap),
            (checkout, t.checkout_cap),
        ];
        let by_threads = growth
            .base
            .saturating_add(growth.per_thread.saturating_mul(u64::from(threads)));
        let (part, most) = shares
            .into_iter()
            .map(|(share, cap)| share.unwrap_or(&empty).free(cap, &self.budget, t))
            .map(|(free, memory)| Free {
                memory,
                threads: free.min(self.threads),
            })
            .chain([machine])
            .fold((by_threads, growth.most), |(part, most), free| {
                (part.min(free.part(threads)), most.min(free.most(asked)))
            });
        part.max(growth.wanted)
            .min(most)
            .min(u64::try_from(memory).unwrap_or(0).saturating_sub(kept))
            .max(asked)
    }
}

/// Extra CPU for a live run comes only from released threads. Keep its
/// memory, locks and project charges in the room and add no new claims.
pub fn live_width(
    machine: &crate::model::Machine,
    leases: &[crate::schedule::Live],
    own: &crate::schedule::Live,
    ceiling: u32,
) -> u32 {
    let current = own.charged_threads();
    if ceiling <= current || own.remaining_threads.is_some() {
        return current;
    }
    let ticket = &own.lease.ticket;
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = ticket.policy.budget(machine).strictest(kept);
    let room = Room::new(&budget, machine, leases);
    widened(&room, leases, own, ceiling, budget.threads)
}

/// `own`'s threads and what `room` has beside them, up to `ceiling`, while all the leases together
/// hold at most `most`.
pub(super) fn widened(
    room: &Room,
    leases: &[crate::schedule::Live],
    own: &crate::schedule::Live,
    ceiling: u32,
    most: u32,
) -> u32 {
    let current = own.charged_threads();
    let held = leases
        .iter()
        .filter(|live| crate::schedule::machine_charge(&live.lease.ticket, leases))
        .map(|live| live.charged_threads())
        .fold(0, u32::saturating_add);
    let mut extra = own.lease.ticket.clone();
    extra.ask = crate::model::Ask::resources(ceiling.saturating_sub(current), 0);
    let offer = room.fits(&extra, None).unwrap_or_default();
    current.saturating_add(offer.min(most.saturating_sub(held)))
}
