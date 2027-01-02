//! The rules of a run's test slots, its memory and its one build turn, as pure logic: a table and a
//! request go in, the next table and an answer come out. Nothing here reads a file, a clock or a
//! process, so a test can walk through every order in which work starts, ends and dies.
//!
//! - A request names all it needs, and gets all of it or nothing. So nothing holds a slot while it
//!   waits for memory, or memory while it waits for a slot.
//! - Long work stands in line by its place. The first of it that the end of the running cases alone
//!   would let start keeps the room that comes free: no case and no other long work starts before
//!   it. While something longer holds what it needs, the cases go on in the slots that are left.
//! - A suite that starts its processes one by one gives the slot of each back when it ends. It gets one
//!   more while nothing else of the run waits for it.
//! - A build leaves a free turn for a moment to a target that the run started before it and that has
//!   not asked for anything yet, because that one may be about to build. It keeps no room meanwhile.
//! - A build that runs holds what one that started now would get, as far as that is free
//!   ([`Table::grow`]). So it gets wider with its run, and what a running case holds is never taken
//!   from it. A launch that waits for memory goes first, unless the build started with fewer jobs
//!   than the end of the running cases gives it ([`Table::lacks_jobs`]). When the run gets narrower,
//!   the build gives back each job that no compiler uses ([`Table::over`]).
//! - Listings, failed cases and untimed cases go first. Among timed passing cases a target with
//!   none running gets a turn before one with cases running. Within each set the longest case
//!   goes first ([`Next`]), then the target with fewer cases running. A target
//!   whose launch does not fit now, such as a doctest call beside its last case, holds back nobody.
//! - A case that waits for a timer or a server holds a slot and uses no core. So while the cores are
//!   seen idle, the width grows one case at a time and can refill after a burst of exits.
//!   Each extra case pays its full memory charge and never starts beside a case that failed last time,
//!   because that one should meet less load, not more.
//! - Beside a suite, which may hold its slots and sleep, such a case is a guest: the suite can wake at
//!   any time and has time limits of its own. So there are few guests at once, each runs at a low
//!   priority, and one that does not pass runs again on a slot of its own.
//! - Where the run's own memory is used up while a core is idle, the run can borrow what the next case
//!   needs. Only cases use a loan, because they end soon and it then goes back.
//!
//! Room belongs to a row and never to a process. A worker gives back what it holds once it has
//! shown its processes gone. When a worker dies its rows stay, and only the run's coordinator
//! removes them, once it has shown the worker's processes gone.

mod allowance;
mod ask;
mod build;
mod case;
mod grow;
mod line;
mod memory;
mod room;
mod suite;

pub use allowance::Allowance;
pub use ask::{Answer, Ask, Busy, Grows, Lack, Long, Next, Room, Takes};
pub use memory::Demand;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Another version's table is a fault, never an empty one.
pub const VERSION: u32 = 11;

/// What one run's work holds and waits for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    version: u32,
    allowance: Allowance,
    /// The bytes that the run borrows beside those.
    lent: u64,
    /// The run's threads: how many test processes may run at once, and the most compiler jobs of a
    /// build. When it falls below what is held, nothing that needs a slot starts
    /// until enough of it ended.
    slots: u32,
    /// What each member's cases and other launches hold, one slot for each launch.
    cases: BTreeMap<String, Room>,
    /// What each suite of another runner, and the shared steps, hold for as long as they run.
    suites: BTreeMap<String, Room>,
    /// The suites that have work for one more process than they may start.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    wishes: BTreeSet<String>,
    /// The one build that runs.
    turn: Option<Turn>,
    /// The long work that waits, by its place, with whether it may pass an earlier suite.
    line: BTreeMap<u32, (String, Long, bool)>,
    /// The targets that the run started and that have not asked for anything yet, by their place.
    /// Any of them may be about to build.
    silent: BTreeMap<u32, String>,
    /// The targets that may not run a test yet. One of them stands in no line for a test, because it
    /// could not use what it would keep from others.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    held: BTreeSet<String>,
    /// Members whose tests did not pass on borrowed cores.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    own_slots: BTreeSet<String>,
    /// Every ordinary case holds the count it saw before launch, including a case that
    /// itself takes an extra slot. Returning a slot never decreases the count.
    extra_starts: u64,
    retries: u32,
    /// The first waiting launch per target, in order of place.
    waiting: BTreeMap<u32, Waiting>,
    /// Permission to start extra cases until the current look expires.
    more: Option<More>,
    /// A recent reading can let ordinary cases share the runner's memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample: Option<memory::Sample>,
    /// The most slots held after an extra start. Expiry pauses refills until the next look.
    reached: u32,
    /// The cases that run beyond the run's slots, on the cores that the others leave idle.
    beyond: u32,
    /// Cases started beyond a plain run's slots, in arrival order. Each saves
    /// these bytes once it takes a slot. A gate always pays the full charge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extras: Vec<(String, u64)>,
    /// Why nothing of the run may start any more. It never changes back.
    refused: Option<String>,
}

/// A waiting launch speaks for the other cases ready at its target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
struct Waiting {
    member: String,
    next: Next,
    each: u64,
    ready: u32,
}

/// The build that has the turn.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    member: String,
    room: Room,
    /// What it asked for, while its jobs can change.
    grows: Option<Jobs>,
    /// The most jobs it had.
    most: u32,
    /// The jobs that it gets once the cases end that ran when it started.
    due: u32,
    /// The jobs that it is charged for and that it may never have been told of, because the process
    /// that was to tell it is gone. They stay charged until the build ends, and it gets no more.
    unsure: u32,
}

/// The compiler jobs that a build asks for: at most `width`, of `each` bytes, beside a case that takes
/// at most `beside` bytes. What the case is charged can change while the build runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Jobs {
    width: u32,
    each: u64,
    beside: u64,
}

/// Cases may start beyond the run's slots while fewer than `slots` are held, and until `until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct More {
    slots: u32,
    until: u64,
}

impl Table {
    /// The table of a run that has started nothing yet.
    pub fn new(allowance: Allowance, slots: u32) -> Self {
        Self {
            version: VERSION,
            allowance,
            lent: 0,
            slots: slots.max(1),
            cases: BTreeMap::new(),
            suites: BTreeMap::new(),
            wishes: BTreeSet::new(),
            turn: None,
            line: BTreeMap::new(),
            silent: BTreeMap::new(),
            held: BTreeSet::new(),
            own_slots: BTreeSet::new(),
            extra_starts: 0,
            retries: 0,
            waiting: BTreeMap::new(),
            more: None,
            sample: None,
            reached: 0,
            beyond: 0,
            extras: Vec::new(),
            refused: None,
        }
    }

    /// The table of a run that shares `allowance` from now on, which is never less than before. What
    /// the run gets of its own can be a loan that it had.
    pub fn raised(&self, allowance: Allowance) -> Self {
        let mut next = self.clone();
        if allowance.memory > next.allowance.memory {
            let more = allowance.memory - next.allowance.memory;
            next.lent = next.lent.saturating_sub(more);
            next.allowance = allowance;
            next.grow();
        }
        next
    }

    /// Forgets a look at the cores that is too old at the time `now`.
    pub fn expire(&mut self, now: u64) {
        self.sample.take_if(|sample| sample.until < now);
        self.more.take_if(|more| more.until < now);
    }

    /// Whether this version wrote it.
    pub fn known(&self) -> bool {
        self.version == VERSION
    }

    /// Why nothing of the run may start any more, once that is so.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The table after `member` asked `ask`, and the answer. An error starts nothing and changes
    /// nothing.
    pub fn next(&self, member: &str, ask: Ask<'_>) -> Result<(Self, Answer), String> {
        let mut next = self.clone();
        // A restriction set before the first ask says nothing about a pending build.
        if !matches!(ask, Ask::Holds(_) | Ask::OwnSlots) {
            next.silent.retain(|_, silent| silent != member);
        }
        let nothing = Answer::Granted(Room::default());
        let mut answer = match ask {
            Ask::Starts { place } => {
                next.silent.insert(place, member.to_owned());
                nothing
            }
            Ask::Quiet => nothing,
            Ask::OwnSlots => {
                next.own_slots.insert(member.to_owned());
                nothing
            }
            Ask::Holds(holds) => {
                match holds {
                    true => next.held.insert(member.to_owned()),
                    false => next.held.remove(member),
                };
                nothing
            }
            Ask::LongEnded => Answer::Granted(next.long_ended(member)),
            Ask::CaseEnded { room } | Ask::CaseFailed { room } => {
                let overlapped = matches!(ask, Ask::CaseFailed { .. })
                    && room.before.is_some_and(|before| before < self.extra_starts);
                next.case_ended(member, room)?;
                next.retries += u32::from(overlapped);
                Answer::Granted(Room {
                    overlapped,
                    ..Room::default()
                })
            }
            Ask::Retried => {
                next.retries = self.retries.checked_sub(1).ok_or("no pending retry")?;
                nothing
            }
            Ask::NoCase { place } => {
                next.waits_no_more(member, place);
                nothing
            }
            Ask::Gone => {
                next.gone(member);
                nothing
            }
            Ask::Lost { why } => {
                next.refused.get_or_insert_with(|| why.to_owned());
                nothing
            }
            Ask::Width { slots } => {
                next.width(slots);
                nothing
            }
            Ask::Look { busy, until } => {
                let idle = next.looked(busy, until);
                next.borrows(idle)
            }
            Ask::Lent { bytes } => {
                next.lent = bytes;
                next.borrows(false)
            }
            _ if self.refused.is_some() => return Err(self.refused.clone().unwrap_or_default()),
            Ask::Keeps => Answer::Granted(next.keeps(member)?),
            Ask::Long {
                place,
                work,
                passes,
            } => next.long(member, (place, work), passes)?,
            Ask::Processes { slots, each } => next.processes(member, (slots, each))?,
            Ask::Case {
                ready,
                place,
                next: first,
                each,
                job,
            } => next.case(member, (place, first), (each, job), ready)?,
        };
        next.grow();
        if let Ask::Width { .. } = ask {
            answer = Answer::Granted(Room {
                slots: next.in_use(),
                ..Room::default()
            });
        }
        Ok((next, answer))
    }

    /// Takes back what the long work of `member` holds, and says the most jobs that a build had.
    fn long_ended(&mut self, member: &str) -> Room {
        let turn = self.turn.take_if(|turn| turn.member == member);
        self.suites.remove(member);
        self.wishes.remove(member);
        self.line.retain(|_, (who, ..)| who != member);
        self.within();
        Room {
            jobs: turn.map_or(0, |turn| turn.most),
            ..Room::default()
        }
    }

    fn gone(&mut self, member: &str) {
        self.cases.remove(member);
        self.extras.retain(|(who, _)| who != member);
        self.long_ended(member);
        self.held.remove(member);
        self.waiting.retain(|_, wait| wait.member != member);
    }
}

#[cfg(test)]
mod tests;
