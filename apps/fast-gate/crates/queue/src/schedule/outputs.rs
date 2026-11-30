use super::room::Room;
use super::walk::Walk;
use super::{Reason, Verdict, Waiter};
use crate::model::LockMode;
use crate::store::OutputDebit;

struct Reserve<'a> {
    debit: &'a OutputDebit,
    threads: u32,
    memory: u64,
}

impl Reserve<'_> {
    fn apply(&self, room: &mut Room, sign: i64) {
        room.output_room(
            self.debit,
            i64::from(self.threads) * sign,
            i64::try_from(self.memory).unwrap_or(i64::MAX) * sign,
        );
    }
}

pub(super) struct OutputRoom<'a>(Vec<Reserve<'a>>);

impl<'a> OutputRoom<'a> {
    pub(super) fn charge(room: &mut Room, debits: &'a [OutputDebit]) -> Self {
        let holds = debits
            .iter()
            .map(|debit| {
                room.output_room(
                    debit,
                    0,
                    i64::try_from(debit.retained_ram).unwrap_or(i64::MAX),
                );
                let reserve = Reserve {
                    debit,
                    threads: debit.reader_threads,
                    memory: debit.reader_memory,
                };
                reserve.apply(room, 1);
                reserve
            })
            .collect();
        Self(holds)
    }

    pub(super) fn can_drain(&self, waiter: &Waiter) -> bool {
        self.0.iter().any(|reserve| {
            Self::for_reader(reserve, waiter)
                && reserve.threads >= waiter.ticket.ask.threads_min
                && reserve.memory >= waiter.ticket.ask.memory
        })
    }

    fn for_reader(reserve: &Reserve<'_>, waiter: &Waiter) -> bool {
        waiter.ticket.allocation_parent() == reserve.debit.parent.as_ref()
            && reserve.debit.readers.contains(&waiter.ticket.run)
            && waiter.ticket.output_bindings.reads.first() == Some(&reserve.debit.generation)
    }

    fn for_producer(reserve: &Reserve<'_>, waiter: &Waiter) -> bool {
        reserve.debit.producer.as_ref() == Some(&waiter.ticket.registration())
            && waiter.ticket.output_bindings.produces.as_ref() == Some(&reserve.debit.generation)
    }

    fn conflicting_lock(&self, waiter: &Waiter) -> Option<Reason> {
        use LockMode::Exclusive;
        self.0
            .iter()
            .filter(|hold| !Self::for_reader(hold, waiter) && !Self::for_producer(hold, waiter))
            .find_map(|hold| {
                waiter.ticket.ask.locks.iter().find_map(|(name, mode)| {
                    hold.debit
                        .reader_locks
                        .get(name)
                        .filter(|held| **held == Exclusive || *mode == Exclusive)
                        .map(|_| Reason::Lock { name: name.clone() })
                })
            })
    }

    /// Project the funded portion as the selected reader's own room. Consumption transfers
    /// from the reservation to each exact projected grant without freeing it to other jobs.
    pub(super) fn decide(
        &mut self,
        walk: &mut Walk<'_>,
        waiter: &Waiter,
        starved: bool,
        place: usize,
    ) -> Verdict {
        if let Some(reason) = self.conflicting_lock(waiter) {
            return Verdict::Waits { reason, place };
        }
        if let Some(reserve) = self
            .0
            .iter_mut()
            .find(|hold| Self::for_producer(hold, waiter))
        {
            let retained = i64::try_from(reserve.debit.retained_ram).unwrap_or(i64::MAX);
            walk.room.output_room(reserve.debit, 0, -retained);
            reserve.apply(&mut walk.room, -1);
            let verdict = walk.decide_funded(waiter, place);
            if !matches!(&verdict, Verdict::Granted { .. }) {
                walk.room.output_room(reserve.debit, 0, retained);
                reserve.apply(&mut walk.room, 1);
            } else {
                reserve.threads = 0;
                reserve.memory = 0;
            }
            return verdict;
        }
        let Some(reserve) = self
            .0
            .iter_mut()
            .find(|hold| Self::for_reader(hold, waiter))
        else {
            return walk.decide(waiter, starved, place);
        };
        reserve.apply(&mut walk.room, -1);
        let verdict = walk.decide_funded(waiter, place);
        if let Verdict::Granted { threads, memory } = &verdict {
            reserve.threads = reserve.threads.saturating_sub(*threads);
            reserve.memory = reserve.memory.saturating_sub(*memory);
        }
        reserve.apply(&mut walk.room, 1);
        verdict
    }
}
