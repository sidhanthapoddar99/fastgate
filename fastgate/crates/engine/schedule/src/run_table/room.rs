//! What the work of a run holds of its threads and its memory, and what is left.

use super::{Long, Room, Table};

impl Table {
    /// All that is held now, or by anything but cases.
    pub(super) fn held(&self, with_cases: bool) -> Room {
        let cases = self.cases.values().filter(|_| with_cases);
        let long = self
            .suites
            .values()
            .chain(self.turn.iter().map(|turn| &turn.room));
        let mut held = long.chain(cases).fold(Room::default(), |sum, room| Room {
            slots: sum.slots.saturating_add(room.slots),
            bytes: sum.bytes.saturating_add(room.bytes),
            jobs: sum.jobs.saturating_add(room.jobs),
            again: sum.again.saturating_add(room.again),
            ..Room::default()
        });
        // The oldest extra cases take returned slots first. Keep the original
        // grants intact so an exit or a worker loss gives back exactly its own.
        if with_cases {
            let on_slots = self.extras.len().saturating_sub(self.beyond as usize);
            for (_, saving) in &self.extras[..on_slots] {
                held.bytes -= saving;
            }
        }
        held
    }

    /// The slots and bytes that are free now, or once no case runs when not `now`. What the running
    /// build lacks is not free.
    pub(super) fn free(&self, now: bool) -> Room {
        let held = self.held(now);
        let bytes = held.bytes.saturating_add(self.lacks_bytes());
        Room {
            slots: self.slots.saturating_sub(held.slots),
            bytes: self.allowance.memory.saturating_sub(bytes),
            ..Room::default()
        }
    }

    /// After a slot came back, or the run got more, a case that ran beyond them has one of its own.
    pub(super) fn within(&mut self) {
        let over = self.held(true).slots.saturating_sub(self.slots);
        self.beyond = self.beyond.min(over);
    }

    /// Sets the run's threads to `slots`, when given.
    pub(super) fn width(&mut self, slots: Option<u32>) {
        let slots = slots.map_or(self.slots, |slots| slots.max(1));
        // A core that was idle for more threads says nothing for fewer.
        if slots < self.slots {
            self.more = None;
            self.reached = 0;
        }
        self.slots = slots;
        self.within();
    }

    /// How many threads are in use: a slot for each test process that has one, and the compiler jobs of
    /// the build beyond the slots it holds itself. Jobs that it may not know of keep no thread in the
    /// run.
    pub fn in_use(&self) -> u32 {
        let jobs = self.turn.as_ref().map_or(0, |turn| {
            let own = turn.room.slots.saturating_add(turn.unsure);
            turn.room.jobs.saturating_sub(own)
        });
        let slots = self.held(true).slots.saturating_sub(self.beyond);
        slots.saturating_add(jobs)
    }

    /// A pool with spare slots and only running cases has nothing to start at this
    /// look. A waiting case can stand for an entire backlog. A live build can still
    /// gain compiler jobs. In either case keep the caller's ceiling.
    pub fn quiet_width(&self) -> Option<u32> {
        if self.cases.is_empty()
            || self.turn.is_some()
            || !self.waiting.is_empty()
            || !self.silent.is_empty()
            || !self.line.is_empty()
            || self.wishes()
        {
            return None;
        }
        let held = self.in_use();
        (held < self.slots).then_some(held)
    }

    /// The threads in use, once they are all the run has and more work waits for one: a test or a suite
    /// of this table, or, with `ready`, a check that has not started.
    pub fn short_of_threads(&self, ready: bool) -> Option<u32> {
        let mut line = self.line.values();
        let suite = line.any(|(_, long, _)| matches!(long, Long::Suite { .. }));
        let waits = ready || suite || !self.waiting.is_empty();
        let used = self.in_use();
        (waits && used >= self.slots).then_some(used)
    }

    /// One slot kept free for Rust tests while a build compiles or a Rust target is starting and
    /// holds no test slot yet.
    pub(super) fn rust_kept(&self) -> u32 {
        let waiting =
            self.turn.as_ref().is_some_and(|turn| turn.room.slots == 0) || !self.silent.is_empty();
        u32::from(self.slots > 1 && self.cases.is_empty() && waiting)
    }
}
