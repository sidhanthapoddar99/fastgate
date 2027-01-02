//! The launches of a run: its cases, their lists and what runs beside them, each on one slot.

use super::{Answer, Busy, Lack, More, Next, Room, Table, Takes, Waiting};
use std::cmp::Reverse;

/// A whole core, in the unit of [`Busy`].
const CORE: u32 = 100;

/// The guests that a run has at most, for so many of its slots. When the suites beside them wake and
/// use every core, on that share of the cores a second process waits. From a half on, the machine
/// counts as over-full, and a test over its time limit is then no failure. Guests alone stay below.
const GUESTS: (u32, u32) = (3, 8);

impl Table {
    pub(super) fn case(
        &mut self,
        member: &str,
        (place, next): (u32, Next),
        (each, job): (u64, Option<u64>),
        ready: u32,
    ) -> Result<Answer, String> {
        if next != Next::Doctest && self.allowance.charge(each) > self.allowance.memory {
            let each = each >> 20;
            return Err(format!(
                "the run's memory cannot fund a launch of {each} MiB"
            ));
        }
        // Whoever gets a slot holds back nobody.
        self.waits_no_more(member, place);
        if next != Next::Listing && self.held.contains(member) {
            return Ok(Answer::Wait(Lack::Threads));
        }
        let held = self.held(true);
        let used = held.bytes.saturating_add(self.lacks_bytes());
        let slots = self.slots.saturating_sub(held.slots);
        let job = self.compiler_job(slots, used, each, job);
        if next == Next::Doctest && job.is_none() {
            return Ok(Answer::Wait(Lack::Threads));
        }
        let beyond = slots == 0 && self.may_go_beyond(member, next, held);
        let free = self.allowance.memory.saturating_add(self.lent);
        let fits = |next, each, bytes| {
            let ordinary = free.saturating_sub(used) >= bytes;
            if slots == 0 && !beyond {
                return false;
            }
            match self.measured(held, next, each) {
                Some(room) => room && (!beyond || ordinary),
                None => ordinary,
            }
        };
        // A process counts for less than it takes only so that no thread of the run stays idle, and
        // a case beyond the threads has none.
        let charge = |each| match beyond {
            true => each,
            false => self.allowance.charge(each),
        };
        let bytes = charge(each);
        let turn = self.turn_of(member, place, next);
        let first = !self.waiting.iter().any(|(place, wait)| {
            self.turn_of(&wait.member, *place, wait.next) > turn
                && fits(wait.next, wait.each, charge(wait.each))
                && !(beyond && self.sits_out(&wait.member, wait.next))
        });
        if self.keeper().is_some() || !first || !fits(next, each, bytes) {
            // Only a case can ask for a loan or hold a place in line.
            if next != Next::Doctest {
                self.waiting.insert(
                    place,
                    Waiting {
                        member: member.to_owned(),
                        next,
                        each,
                        ready: ready.max(1),
                    },
                );
            }
            return Ok(Answer::Wait(if slots == 0 && !beyond {
                Lack::Threads
            } else {
                Lack::Memory
            }));
        }
        Ok(self.launch(member, next, job.unwrap_or(bytes), job.is_some(), beyond))
    }

    /// A compiler job must fit a real slot and the run's own memory. Declining
    /// it still leaves a native case eligible for an idle core or a loan.
    fn compiler_job(&self, slots: u32, used: u64, each: u64, job: Option<u64>) -> Option<u64> {
        let bytes = self.allowance.charge(job?);
        let own = self.allowance.memory.checked_sub(used)?;
        if slots == 0 || bytes > own || self.build_waiting() || self.build_busy() {
            return None;
        }
        // The job may replace one case, but its larger charge must not cost a second one.
        let case = self.allowance.charge(each);
        if bytes > case && slots > 1 && case > 0 {
            let free = own.saturating_add(self.lent);
            let cases = (free / case).min(u64::from(slots));
            if (free - bytes) / case < cases - 1 {
                return None;
            }
        }
        Some(bytes)
    }

    fn launch(&mut self, member: &str, next: Next, bytes: u64, job: bool, beyond: bool) -> Answer {
        let guest = beyond && !self.only_cases();
        let native = matches!(next, Next::Case { failed: false, .. }) && !job;
        let before = native.then_some(self.extra_starts);
        self.extra_starts += u64::from(beyond);
        let saving = beyond
            .then(|| bytes - self.allowance.charge(bytes))
            .filter(|amount| *amount > 0 || !self.extras.is_empty());
        if let Some(amount) = saving {
            self.extras.push((member.to_owned(), amount));
        }
        let again = failed(next).into();
        let held = self.cases.entry(member.to_owned()).or_default();
        held.slots += 1;
        held.jobs += u32::from(job);
        held.bytes += bytes;
        held.again += again;
        let at_once = held.slots;
        self.beyond += u32::from(beyond);
        if beyond {
            self.reached = self.reached.max(self.slots + self.beyond);
        }
        Answer::Granted(Room {
            slots: 1,
            bytes,
            jobs: job.into(),
            again,
            guest,
            extra: beyond,
            saving,
            before,
            at_once,
            overlapped: false,
        })
    }

    /// Whether the launch `next` may start although every slot is held. While the run has more cases
    /// than threads because it lost some, it has to give those back first.
    fn may_go_beyond(&self, member: &str, next: Next, held: Room) -> bool {
        let more = self.more.is_some_and(|more| held.slots < more.slots);
        let own = held.slots == self.slots.saturating_add(self.beyond);
        let active = |who: &String| self.cases.contains_key(who);
        more && own
            && self.has_room_beyond()
            && held.again == 0
            && !self.needs_slot(member, next)
            && !self.own_slots.iter().any(active)
    }

    fn needs_slot(&self, member: &str, next: Next) -> bool {
        failed(next) || self.own_slots.contains(member)
    }

    /// Whether one more case may run beyond the slots: beside other work than cases only a few.
    fn has_room_beyond(&self) -> bool {
        let (some, of) = GUESTS;
        self.retries == 0
            && (self.only_cases() || self.beyond < self.slots.saturating_mul(some) / of)
    }

    /// Whether the waiting `next` keeps no guest back: it needs a slot of its own, and the end of no
    /// case can give it one, because other work holds them all.
    fn sits_out(&self, member: &str, next: Next) -> bool {
        self.needs_slot(member, next) && self.free(false).slots == 0
    }

    /// Whether nothing but cases holds a slot.
    fn only_cases(&self) -> bool {
        self.held(false).slots == 0
    }

    /// Lets cases refill the width reached on idle cores. A waiting case can grow it by one.
    /// Both the run and the machine must have left a core idle: the run of its own threads, and the
    /// machine of those that all runs share, which are fewer than a run that is alone can borrow.
    /// Otherwise, and when a look measured nothing, no more start beyond the slots, and those that
    /// did run on. Answers whether the cores are idle.
    pub(super) fn looked(&mut self, busy: Option<Busy>, until: Option<u64>) -> bool {
        let one_of =
            |threads: u32, busy: u32| busy.saturating_add(CORE) <= threads.saturating_mul(CORE);
        let idle = busy.is_some_and(|busy| {
            let shared = busy.usual.max(self.slots);
            one_of(self.slots, busy.run) && one_of(shared, busy.machine)
        });
        let held = self.held(true).slots;
        if !idle || until.is_none() {
            self.reached = 0;
        }
        // A look can land between many exits and their replacements. Grow only from
        // what is running, so repeated looks never add to an unfilled offer.
        let mut slots = self.reached;
        if held >= self.slots && !self.waiting.is_empty() {
            slots = slots.max(held.saturating_add(1));
        }
        self.more = until
            .filter(|_| idle && slots > self.slots && self.has_room_beyond())
            .map(|until| More { slots, until });
        idle
    }

    /// The loan that the run's work could use, as the answer's bytes: what it holds beyond the run's
    /// own memory, and on `idle` cores what the next case lacks that waits for nothing else.
    pub(super) fn borrows(&self, idle: bool) -> Answer {
        let held = self.held(true);
        let first =
            |(place, wait): &(&u32, &Waiting)| self.turn_of(&wait.member, **place, wait.next);
        let starts = idle && self.keeper().is_none() && self.lacks_jobs() == 0;
        let could = |(_, wait): &(&u32, &Waiting)| !self.sits_out(&wait.member, wait.next);
        let waits = self.waiting.iter().filter(|waits| starts && could(waits));
        let waits = waits.max_by_key(first);
        let next = waits.map_or(0, |(_, wait)| match held.slots < self.slots {
            true => self.allowance.charge(wait.each),
            false if self.may_go_beyond(&wait.member, wait.next, held) => wait.each,
            false => 0,
        });
        // A measured wave may hold more nominal charges than the grant. It
        // needs no loan for those bytes and must not raise the kernel limit.
        let bytes = if self.sample.is_some() && held.bytes > self.allowance.memory {
            held.bytes
                .min(self.allowance.memory.saturating_add(self.lent))
        } else {
            held.bytes.saturating_add(next)
        };
        Answer::Granted(Room {
            bytes: bytes.saturating_sub(self.allowance.memory),
            ..Room::default()
        })
    }

    /// Where a target stands among those that wait for a slot. The greatest is first.
    fn turn_of(&self, member: &str, place: u32, next: Next) -> impl Ord + use<> {
        let runs = self.cases.get(member).map_or(0, |room| room.slots);
        // A stream of long cases can reclaim every slot while a short group waits.
        // Give each ready group a turn before adding parallelism to another one.
        // Listings, previous failures and unknown times keep their priority.
        let extra = runs > 0
            && matches!(
                next,
                Next::Case {
                    failed: false,
                    takes: Takes::Millis(_)
                }
            );
        (!extra, next, Reverse(runs), Reverse(place))
    }

    pub(super) fn case_ended(&mut self, member: &str, room: Room) -> Result<(), String> {
        if let Some(sample) = &mut self.sample {
            sample.completed |= room.before.is_some();
        }
        let fault = || format!("{} bytes came back that nothing held", room.bytes);
        if let Some(amount) = room.saving {
            let index = self
                .extras
                .iter()
                .position(|(who, saved)| who == member && *saved == amount)
                .ok_or_else(fault)?;
            self.extras.remove(index);
        }
        let held = self.cases.get_mut(member).ok_or_else(fault)?;
        held.bytes = held.bytes.checked_sub(room.bytes).ok_or_else(fault)?;
        held.again = held.again.checked_sub(room.again).ok_or_else(fault)?;
        held.slots -= 1;
        held.jobs = held.jobs.checked_sub(room.jobs).ok_or_else(fault)?;
        if held.slots == 0 {
            let left = self.cases.remove(member).map_or(0, |room| room.bytes);
            if left > 0 {
                return Err(format!("{left} bytes of ended launches did not come back"));
            }
        }
        self.within();
        Ok(())
    }

    pub(super) fn waits_no_more(&mut self, member: &str, place: u32) {
        if self
            .waiting
            .get(&place)
            .is_some_and(|wait| wait.member == member)
        {
            self.waiting.remove(&place);
        }
    }
}

/// Whether `next` is a case that failed the last time, so this run repeats it.
fn failed(next: Next) -> bool {
    matches!(next, Next::Case { failed: true, .. })
}
