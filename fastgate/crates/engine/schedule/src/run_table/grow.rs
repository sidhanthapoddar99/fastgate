//! How the build that runs gets more jobs.

use super::Table;
use super::build::jobs_on;

impl Table {
    /// Gives the running build the jobs that one which starts now would get, as far as their memory
    /// is free. The room that long work in line keeps is not, and neither is what the launches that
    /// wait could start on, but the jobs that the build lacks since its start go before both.
    pub(super) fn grow(&mut self) {
        let Some((room, jobs)) = self.growing() else {
            return;
        };
        let unsure = self.turn.as_ref().is_some_and(|turn| turn.unsure > 0);
        let lacks = self.lacks_jobs();
        if unsure || self.refused.is_some() {
            return;
        }
        let reserved = self.keeper().is_some();
        if reserved && lacks == 0 {
            return;
        }
        let held = self.held(true).bytes;
        let bytes = self.allowance.memory.saturating_sub(held);
        // Without a waiter the original width is no boundary. A build
        // that gave back jobs may now have room for even more than before.
        let more = if lacks > 0 && (reserved || !self.waiting.is_empty()) {
            lacks.min(jobs_on(bytes, jobs.each))
        } else {
            let wanted = self.compiles(jobs.width.min(self.slots), (jobs.each, jobs.beside));
            let waits = self.waiting.values().map(|(.., each)| *each).max();
            let first = self.waiting.len().min(self.free(true).slots as usize) as u64;
            let first = first.saturating_mul(self.allowance.charge(waits.unwrap_or(0)));
            let fits = jobs_on(bytes.saturating_sub(first), jobs.each);
            wanted.saturating_sub(room.jobs).min(fits)
        };
        self.resize(room.jobs + more);
    }

    /// The jobs that the running build still lacks because cases held their memory when it started.
    /// Nothing else starts on what comes free before it has them. Otherwise the cases, of which there
    /// can be hundreds, would keep a long build as narrow as it started.
    pub(super) fn lacks_jobs(&self) -> u32 {
        let turn = self.turn.as_ref();
        let turn = turn.filter(|turn| turn.grows.is_some() && turn.unsure == 0);
        turn.map_or(0, |turn| {
            let due = turn.due.min(self.slots);
            due.saturating_sub(turn.room.jobs)
        })
    }

    /// The memory of [`Self::lacks_jobs`].
    pub(super) fn lacks_bytes(&self) -> u64 {
        let each = self.growing().map_or(0, |(_, jobs)| jobs.each);
        each.saturating_mul(self.lacks_jobs().into())
    }
}
