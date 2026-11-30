use super::room::Room;
use super::walk::Walk;
use super::{Verdict, Waiter};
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
            reserve.debit.readers.contains(&waiter.ticket.run)
                && reserve.threads >= waiter.ticket.ask.threads_min
                && reserve.memory >= waiter.ticket.ask.memory
        })
    }

    /// Project the funded portion as the selected reader's own room. Consumption transfers
    /// from the reservation to each exact projected grant without freeing it to other jobs.
    pub(super) fn decide(
        &mut self,
        walk: &mut Walk,
        waiter: &Waiter,
        starved: bool,
        place: usize,
    ) -> Verdict {
        let Some(reserve) = self
            .0
            .iter_mut()
            .find(|hold| hold.debit.readers.contains(&waiter.ticket.run))
        else {
            return walk.decide(waiter, starved, place);
        };
        reserve.apply(&mut walk.room, -1);
        let verdict = walk.decide(waiter, starved, place);
        if let Verdict::Granted { threads, memory } = &verdict {
            reserve.threads = reserve.threads.saturating_sub(*threads);
            reserve.memory = reserve.memory.saturating_sub(*memory);
        }
        reserve.apply(&mut walk.room, 1);
        verdict
    }
}
