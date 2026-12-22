//! The rules of a run's test slots, its memory and its one build turn, as pure logic: a table and a
//! request go in, the next table and an answer come out. Nothing here reads a file, a clock or a
//! process, so a test can walk through every order in which work starts, ends and dies.
//!
//! - A request names all it needs, and gets all of it or nothing. So nothing holds a slot while it
//!   waits for memory, or memory while it waits for a slot.
//! - Long work stands in line by its place. The first of it that the end of the running cases alone
//!   would let start keeps the room that comes free: no case and no other long work starts before
//!   it. While something longer holds what it needs, the cases go on in the slots that are left.
//! - A build leaves a free turn for a moment to a target that the run started before it and that has
//!   not asked for anything yet, because that one may be about to build. It keeps no room meanwhile.
//! - Among the cases a free slot goes to the target whose next case comes first in the one order of
//!   the run ([`Next`]). Between equals, such as cases that no run has timed, it goes to the target
//!   with the fewest running, so no target waits until another has started all of its own. A target
//!   whose launch does not fit now, such as a doctest call beside its last case, holds back nobody.
//!
//! Room belongs to a row and never to a process. A worker gives back what it holds once it has
//! shown its processes gone. When a worker dies its rows stay, and only the run's coordinator
//! removes them, once it has shown the worker's processes gone.

mod ask;

pub(crate) use ask::{Answer, Ask, Long, Next, Room, Takes};

use fastgate_run::machine::Allowance;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Another version's table is a fault, never an empty one.
pub(super) const VERSION: u32 = 2;

/// What one run's work holds and waits for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
    version: u32,
    allowance: Allowance,
    /// The run's threads: how many test processes may run at once, and the most compiler jobs a
    /// build may start with. When it falls below what is held, nothing that needs a slot starts
    /// until enough of it ended.
    slots: u32,
    /// What each member's cases and other launches hold, one slot for each launch.
    cases: BTreeMap<String, Room>,
    /// What each suite of another runner, and the shared steps, hold for as long as they run.
    suites: BTreeMap<String, Room>,
    /// The one build that runs.
    turn: Option<(String, Room)>,
    /// The long work that waits, by its place, with whether it may pass an earlier suite.
    line: BTreeMap<u32, (String, Long, bool)>,
    /// The targets that the run started and that have not asked for anything yet, by their place.
    /// Any of them may be about to build.
    silent: BTreeMap<u32, String>,
    /// The targets that have a launch waiting, by their place, with what it is and its bytes.
    waiting: BTreeMap<u32, (String, Next, u64)>,
    /// Why nothing of the run may start any more. It never changes back.
    refused: Option<String>,
}

impl Table {
    pub(super) fn new(allowance: Allowance, slots: u32) -> Self {
        Self {
            version: VERSION,
            allowance,
            slots: slots.max(1),
            cases: BTreeMap::new(),
            suites: BTreeMap::new(),
            turn: None,
            line: BTreeMap::new(),
            silent: BTreeMap::new(),
            waiting: BTreeMap::new(),
            refused: None,
        }
    }

    /// The table of a run that shares `allowance` from now on, which is never less than before.
    pub(super) fn raised(&self, allowance: Allowance) -> Self {
        let mut next = self.clone();
        if allowance.memory > next.allowance.memory {
            next.allowance = allowance;
        }
        next
    }

    pub(super) fn known(&self) -> bool {
        self.version == VERSION
    }

    /// Why nothing of the run may start any more, once that is so.
    pub(super) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The table after `member` asked `ask`, and the answer. An error starts nothing and changes
    /// nothing.
    pub(super) fn next(&self, member: &str, ask: Ask<'_>) -> Result<(Self, Answer), String> {
        let mut next = self.clone();
        // Whatever it asks, it is silent no more.
        next.silent.retain(|_, silent| silent != member);
        let nothing = Answer::Granted(Room::default());
        let answer = match ask {
            Ask::Starts { place } => {
                next.silent.insert(place, member.to_owned());
                nothing
            }
            Ask::Quiet => nothing,
            Ask::LongEnded => {
                next.long_ended(member);
                nothing
            }
            Ask::CaseEnded { bytes } => {
                next.case_ended(member, bytes)?;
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
            Ask::Width { slots } => next.width(slots),
            _ if self.refused.is_some() => return Err(self.refused.clone().unwrap_or_default()),
            Ask::Long {
                place,
                work,
                passes,
            } => next.long(member, (place, work), passes)?,
            Ask::Case {
                place,
                next: first,
                each,
                job,
            } => next.case(member, (place, first), (each, job))?,
        };
        Ok((next, answer))
    }

    fn long(
        &mut self,
        member: &str,
        (place, work): (u32, Long),
        passes: bool,
    ) -> Result<Answer, String> {
        let work = self.fundable(member, work)?;
        let waits = self
            .line
            .entry(place)
            .or_insert_with(|| (member.to_owned(), work, passes));
        if waits.0 != member {
            return Err(format!("two pieces of long work wait at place {place}"));
        }
        (waits.1, waits.2) = (work, passes);
        let Some(room) = self.fits(work, true) else {
            return Ok(Answer::Wait);
        };
        if !self.may_start(place, work, passes) {
            return Ok(Answer::Wait);
        }
        self.line.remove(&place);
        match work {
            Long::Build { .. } => {
                self.turn = Some((member.to_owned(), room));
                // It waited for them once, so no later build does again.
                self.silent.retain(|silent, _| *silent > place);
            }
            Long::Suite { .. } => drop(self.suites.insert(member.to_owned(), room)),
        }
        Ok(Answer::Granted(room))
    }

    /// `work` as this run can ever fund it, or why it cannot.
    fn fundable(&self, member: &str, work: Long) -> Result<Long, String> {
        match work {
            Long::Build { each, .. } if self.allowance.memory < each => Err(format!(
                "the run's memory cannot fund one compiler job ({} MiB)",
                each >> 20
            )),
            // One target builds one thing at a time, so it kept this one itself, because it could
            // not show that build ended.
            Long::Build { .. } if self.turn.as_ref().is_some_and(|(who, _)| who == member) => {
                Err("the processes of an earlier build could not be shown to have ended".into())
            }
            // A build of no width still compiles, with one job, and none starts wider than the run
            // is by then.
            Long::Build {
                width,
                slots,
                each,
                beside,
                yields,
            } => Ok(Long::Build {
                width: width.min(self.slots).max(1),
                slots: slots.min(self.slots),
                each,
                beside: self.allowance.charge(beside),
                yields,
            }),
            Long::Suite { .. } if self.suites.contains_key(member) => {
                Err("a suite took its room twice".into())
            }
            Long::Suite {
                slots,
                processes,
                each,
            } => Ok(Long::Suite {
                slots: slots.min(self.slots),
                processes,
                each,
            }),
        }
    }

    /// Whether the long work at `place`, whose room is free, may take it before all that waits.
    fn may_start(&self, place: u32, work: Long, passes: bool) -> bool {
        let kept = self.keeper().is_none_or(|(first, keeps)| {
            first == place || passes && is_suite(work) && is_suite(keeps)
        });
        kept && !self.barred(place, work, passes)
    }

    /// Whether something earlier keeps the long work at `place` from starting, although its room is
    /// free. A suite takes no room that an earlier suite in line waits for, although something longer
    /// than a case holds the rest of it now. A build gives way to an earlier target that may be about
    /// to build, and does not pass an earlier build that does so.
    fn barred(&self, place: u32, work: Long, passes: bool) -> bool {
        let mut earlier = self.line.range(..place);
        match work {
            Long::Suite { .. } => !passes && earlier.any(|(_, (_, waits, _))| is_suite(*waits)),
            Long::Build { .. } => {
                self.gives_way(place, work)
                    || earlier.any(|(place, (_, waits, _))| self.gives_way(*place, *waits))
            }
        }
    }

    /// Whether `work` is a build that still yields, while a target before `place` is silent.
    fn gives_way(&self, place: u32, work: Long) -> bool {
        let silent = || self.silent.range(..place).next().is_some();
        matches!(work, Long::Build { yields: true, .. }) && silent()
    }

    /// The long work that keeps the room that comes free: the first in line that could start if
    /// the running cases alone ended. What is barred could not, so it keeps nothing.
    fn keeper(&self) -> Option<(u32, Long)> {
        let mut line = self.line.iter().map(|(place, waits)| (*place, waits));
        line.find(|(place, (_, work, passes))| {
            self.fits(*work, false).is_some() && !self.barred(*place, *work, *passes)
        })
        .map(|(place, (_, work, _))| (place, *work))
    }

    /// The room that `work` takes, if that is free now, or once no case runs when not `now`.
    fn fits(&self, work: Long, now: bool) -> Option<Room> {
        let free = self.free(now);
        let room = match work {
            Long::Suite {
                slots,
                processes,
                each,
            } => Room {
                slots,
                bytes: self.suite_bytes(processes, each),
                jobs: 0,
            },
            Long::Build { .. } if self.turn.is_some() => return None,
            Long::Build {
                width,
                slots: 0,
                each,
                beside,
                ..
            } => {
                let suites: u64 = self.suites.values().map(|room| room.bytes).sum();
                let left = self.allowance.memory.saturating_sub(suites);
                let jobs = build_jobs(width, left, (each, beside));
                Room {
                    slots: 0,
                    bytes: u64::from(jobs) * each,
                    jobs,
                }
            }
            // A call that runs doctests keeps the turn and the width it starts with until they end.
            // So it waits for half of what it could get once no case runs, as a suite of a fixed
            // width does. What a suite holds may stay in use for long, so it does not count.
            Long::Build {
                width,
                slots,
                each,
                beside,
                ..
            } => {
                let jobs = |free: Room| {
                    build_jobs(width.min(slots).min(free.slots), free.bytes, (each, beside))
                };
                let least = jobs(self.free(false)).div_ceil(2);
                let jobs = Some(jobs(free)).filter(|jobs| *jobs >= least)?;
                Room {
                    slots: jobs,
                    bytes: u64::from(jobs) * each,
                    jobs,
                }
            }
        };
        let some = !matches!(work, Long::Build { .. }) || room.jobs > 0;
        (some && room.slots <= free.slots && room.bytes <= free.bytes).then_some(room)
    }

    /// The memory of `processes` that take at most `each` bytes, or all the run has.
    fn suite_bytes(&self, processes: u32, each: u64) -> u64 {
        let all = self.allowance.charge(each).saturating_mul(processes.into());
        all.min(self.allowance.memory)
    }

    /// All that is held now, or by anything but cases.
    fn held(&self, with_cases: bool) -> Room {
        let cases = self.cases.values().filter(|_| with_cases);
        let long = self.suites.values().chain(self.turn.iter().map(|(_, r)| r));
        long.chain(cases).fold(Room::default(), |sum, room| Room {
            slots: sum.slots.saturating_add(room.slots),
            bytes: sum.bytes.saturating_add(room.bytes),
            jobs: sum.jobs.saturating_add(room.jobs),
        })
    }

    /// The slots and bytes that are free now, or once no case runs when not `now`.
    fn free(&self, now: bool) -> Room {
        let held = self.held(now);
        Room {
            slots: self.slots.saturating_sub(held.slots),
            bytes: self.allowance.memory.saturating_sub(held.bytes),
            jobs: 0,
        }
    }

    fn case(
        &mut self,
        member: &str,
        (place, next): (u32, Next),
        (each, job): (u64, Option<u64>),
    ) -> Result<Answer, String> {
        let bytes = self.allowance.charge(each);
        if bytes > self.allowance.memory {
            let each = each >> 20;
            return Err(format!(
                "the run's memory cannot fund a launch of {each} MiB"
            ));
        }
        // Whoever gets a slot holds back nobody.
        self.waits_no_more(member, place);
        let fits = |free: Room, bytes: u64| free.slots > 0 && free.bytes >= bytes;
        let now = self.free(true);
        let turn = self.turn_of(member, place, next);
        let first = !self.waiting.iter().any(|(place, (member, next, bytes))| {
            self.turn_of(member, *place, *next) > turn && fits(now, *bytes)
        });
        if self.keeper().is_some() || !first || !fits(now, bytes) {
            self.waiting.insert(place, (member.to_owned(), next, bytes));
            return Ok(Answer::Wait);
        }
        let job = job.map(|each| self.allowance.charge(each));
        let job = job.filter(|bytes| fits(now, *bytes));
        let bytes = job.unwrap_or(bytes);
        let held = self.cases.entry(member.to_owned()).or_default();
        held.slots += 1;
        held.bytes += bytes;
        Ok(Answer::Granted(Room {
            slots: 1,
            bytes,
            jobs: job.is_some().into(),
        }))
    }

    /// Where a target stands among those that wait for a slot. The greatest is first.
    fn turn_of(&self, member: &str, place: u32, next: Next) -> impl Ord + use<> {
        let runs = self.cases.get(member).map_or(0, |room| room.slots);
        (next, Reverse(runs), Reverse(place))
    }

    fn case_ended(&mut self, member: &str, bytes: u64) -> Result<(), String> {
        let fault = || format!("{bytes} bytes came back that nothing held");
        let held = self.cases.get_mut(member).ok_or_else(fault)?;
        held.bytes = held.bytes.checked_sub(bytes).ok_or_else(fault)?;
        held.slots -= 1;
        if held.slots == 0 {
            let left = self.cases.remove(member).map_or(0, |room| room.bytes);
            if left > 0 {
                return Err(format!("{left} bytes of ended launches did not come back"));
            }
        }
        Ok(())
    }

    /// Sets the run's threads to `slots`, when given, and answers how many are in use: a slot for
    /// each test process, and the compiler jobs of the build beyond the slots it holds itself.
    fn width(&mut self, slots: Option<u32>) -> Answer {
        self.slots = slots.map_or(self.slots, |slots| slots.max(1));
        let build = self
            .turn
            .as_ref()
            .map_or(Room::default(), |(_, room)| *room);
        let beyond = build.jobs.saturating_sub(build.slots);
        Answer::Granted(Room {
            slots: self.held(true).slots.saturating_add(beyond),
            ..Room::default()
        })
    }

    fn waits_no_more(&mut self, member: &str, place: u32) {
        if self
            .waiting
            .get(&place)
            .is_some_and(|(who, ..)| who == member)
        {
            self.waiting.remove(&place);
        }
    }

    fn long_ended(&mut self, member: &str) {
        self.turn.take_if(|(who, _)| who == member);
        self.suites.remove(member);
        self.line.retain(|_, (who, ..)| who != member);
    }

    fn gone(&mut self, member: &str) {
        self.long_ended(member);
        self.cases.remove(member);
        self.waiting.retain(|_, (who, ..)| who != member);
    }
}

/// The jobs, of `each` bytes, of a build of at most `width` on `left` bytes: what these hold beside
/// the `beside` bytes of one case, so a case of another target can still start beside it. At least
/// one job when there is room for it. A compile gets what the suites leave, so it never starts
/// narrower because of the cases that run: it could not grow after.
fn build_jobs(width: u32, left: u64, (each, beside): (u64, u64)) -> u32 {
    if left < each {
        return 0;
    }
    let beside = left.saturating_sub(beside) / each.max(1);
    width.min(u32::try_from(beside).unwrap_or(u32::MAX).max(1))
}

fn is_suite(work: Long) -> bool {
    matches!(work, Long::Suite { .. })
}

#[cfg(test)]
mod tests;
