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
//! - A build that runs holds what one that started now would get, as far as that is free
//!   ([`Table::grow`]). So it gets wider with its run, and what a running case holds is never taken
//!   from it. A launch that waits for memory goes first. When the run gets narrower, the build gives
//!   back each job that no compiler uses ([`Table::over`]).
//! - Among the cases a free slot goes to the target whose next case comes first in the one order of
//!   the run ([`Next`]). Between equals, such as cases that no run has timed, it goes to the target
//!   with the fewest running, so no target waits until another has started all of its own. A target
//!   whose launch does not fit now, such as a doctest call beside its last case, holds back nobody.
//! - A case that waits for a timer or a server holds a slot and uses no core. So while the cores are
//!   seen idle, one case at a time starts beyond the slots ([`Table::looked`]). It is charged its
//!   whole memory, so the memory says how many there can be. It never starts beside a case that failed
//!   the last time, because that one should meet less load, not more.
//! - Beside a suite, which may hold its slots and sleep, such a case is a guest: the suite can wake at
//!   any time and has time limits of its own. So there are few guests at once ([`GUESTS`]), each runs
//!   at a low priority, and one that does not pass runs again on a slot of its own.
//! - Where the run's own memory is used up while a core is idle, the run can borrow what the next case
//!   needs ([`Table::borrows`]). Only cases use a loan, because they end soon and it then goes back.
//!
//! Room belongs to a row and never to a process. A worker gives back what it holds once it has
//! shown its processes gone. When a worker dies its rows stay, and only the run's coordinator
//! removes them, once it has shown the worker's processes gone.

mod ask;

pub(crate) use ask::{Answer, Ask, Long, Next, Room, Takes};
pub use ask::{Busy, Lack};

use fastgate_run::machine::Allowance;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// Another version's table is a fault, never an empty one.
pub(super) const VERSION: u32 = 6;

/// A whole core, in the unit of [`Busy`].
const CORE: u32 = 100;

/// The guests that a run has at most, for so many of its slots. When the suites beside them wake and
/// use every core, on that share of the cores a second process waits. From a half on, the machine
/// counts as over-full, and a test over its time limit is then no failure. Guests alone stay below.
const GUESTS: (u32, u32) = (3, 8);

/// What one run's work holds and waits for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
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
    /// The targets that have a launch waiting, by their place, with what it is and the most bytes
    /// that it takes.
    waiting: BTreeMap<u32, (String, Next, u64)>,
    /// The room for one more case than ran at the last look, which found a core idle.
    more: Option<More>,
    /// The cases that run beyond the run's slots, on the cores that the others leave idle.
    beyond: u32,
    /// Why nothing of the run may start any more. It never changes back.
    refused: Option<String>,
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
    pub(super) fn new(allowance: Allowance, slots: u32) -> Self {
        Self {
            version: VERSION,
            allowance,
            lent: 0,
            slots: slots.max(1),
            cases: BTreeMap::new(),
            suites: BTreeMap::new(),
            turn: None,
            line: BTreeMap::new(),
            silent: BTreeMap::new(),
            held: BTreeSet::new(),
            waiting: BTreeMap::new(),
            more: None,
            beyond: 0,
            refused: None,
        }
    }

    /// The table of a run that shares `allowance` from now on, which is never less than before. What
    /// the run gets of its own can be a loan that it had.
    pub(super) fn raised(&self, allowance: Allowance) -> Self {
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
    pub(super) fn expire(&mut self, now: u64) {
        self.more.take_if(|more| more.until < now);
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
        if !matches!(ask, Ask::Holds(_)) {
            next.silent.retain(|_, silent| silent != member);
        }
        let nothing = Answer::Granted(Room::default());
        let mut answer = match ask {
            Ask::Starts { place } => {
                next.silent.insert(place, member.to_owned());
                nothing
            }
            Ask::Quiet => nothing,
            Ask::Holds(holds) => {
                match holds {
                    true => next.held.insert(member.to_owned()),
                    false => next.held.remove(member),
                };
                nothing
            }
            Ask::LongEnded => Answer::Granted(next.long_ended(member)),
            Ask::CaseEnded { room } => {
                next.case_ended(member, room)?;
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
            Ask::Case {
                place,
                next: first,
                each,
                job,
            } => next.case(member, (place, first), (each, job))?,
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

    fn long(
        &mut self,
        member: &str,
        (place, work): (u32, Long),
        passes: bool,
    ) -> Result<Answer, String> {
        let asked = work;
        let work = self.fundable(member, work)?;
        // A call that also runs what it builds, as one of doctests.
        if matches!(work, Long::Build { slots: 1.., .. }) && self.held.contains(member) {
            return Ok(Answer::Wait(Lack::Threads));
        }
        let waits = self
            .line
            .entry(place)
            .or_insert_with(|| (member.to_owned(), work, passes));
        if waits.0 != member {
            return Err(format!("two pieces of long work wait at place {place}"));
        }
        (waits.1, waits.2) = (work, passes);
        let room = self.fits(work, true);
        let Some(room) = room.filter(|_| self.may_start(place, work, passes)) else {
            return Ok(Answer::Wait(self.lacks(place)));
        };
        self.line.remove(&place);
        match work {
            Long::Build { each, beside, .. } => {
                self.turn = Some(Turn {
                    member: member.to_owned(),
                    room,
                    grows: grows(asked).map(|width| Jobs {
                        width,
                        each,
                        beside,
                    }),
                    most: room.jobs,
                    unsure: 0,
                });
                // It waited for them once, so no later build does again.
                self.silent.retain(|silent, _| *silent > place);
            }
            Long::Suite { .. } => drop(self.suites.insert(member.to_owned(), room)),
        }
        Ok(Answer::Granted(room))
    }

    /// What the long work at `place` waits for: what the first in line up to there lacks, because
    /// that one goes before it.
    fn lacks(&self, place: u32) -> Lack {
        let mut line = self.line.range(..=place).map(|(_, (_, work, _))| *work);
        match line.find(|work| self.fits(*work, true).is_none()) {
            Some(Long::Suite { least, .. }) if least <= self.free(true).slots => Lack::Memory,
            _ => Lack::Threads,
        }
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
            Long::Build { .. } if self.turn.as_ref().is_some_and(|turn| turn.member == member) => {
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
                grows,
            } => Ok(Long::Build {
                width: width.min(self.slots).max(1),
                slots: slots.min(self.slots),
                each,
                beside,
                yields,
                grows,
            }),
            Long::Suite { .. } if self.suites.contains_key(member) => {
                Err("a suite took its room twice".into())
            }
            Long::Suite {
                slots,
                least,
                processes,
                each,
            } => Ok(Long::Suite {
                slots: slots.min(self.slots),
                least: least.min(self.slots),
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
                least,
                processes,
                each,
            } => {
                let bytes = |got| self.suite_bytes(processes.saturating_sub(slots - got), each);
                let fits = |got: &u32| *got <= free.slots && bytes(*got) <= free.bytes;
                let slots = (least..=slots).rev().find(fits)?;
                Room {
                    slots,
                    bytes: bytes(slots),
                    ..Room::default()
                }
            }
            Long::Build { .. } if self.turn.is_some() => return None,
            Long::Build {
                width,
                slots: 0,
                each,
                beside,
                ..
            } => {
                let jobs = self.compiles(width, (each, beside));
                Room {
                    bytes: u64::from(jobs) * each,
                    jobs,
                    ..Room::default()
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
                    self.build_jobs(width.min(slots).min(free.slots), free.bytes, (each, beside))
                };
                let least = jobs(self.free(false)).div_ceil(2);
                let jobs = Some(jobs(free)).filter(|jobs| *jobs >= least)?;
                Room {
                    slots: jobs,
                    bytes: u64::from(jobs) * each,
                    jobs,
                    ..Room::default()
                }
            }
        };
        let some = !matches!(work, Long::Build { .. }) || room.jobs > 0;
        (some && room.slots <= free.slots && room.bytes <= free.bytes).then_some(room)
    }

    /// The jobs of a compile of at most `width`. It gets what the suites leave, so it never starts
    /// narrower because of the cases that run, which end soon.
    fn compiles(&self, width: u32, (each, beside): (u64, u64)) -> u32 {
        let suites: u64 = self.suites.values().map(|room| room.bytes).sum();
        let left = self.allowance.memory.saturating_sub(suites);
        self.build_jobs(width, left, (each, beside))
    }

    /// The jobs, of `each` bytes, of a build of at most `width` on `left` bytes: what these hold
    /// beside a case that takes at most `beside`, so one of another target can still start beside it.
    /// At least one job when there is room for it.
    fn build_jobs(&self, width: u32, left: u64, (each, beside): (u64, u64)) -> u32 {
        if left < each {
            return 0;
        }
        let beside = left.saturating_sub(self.allowance.charge(beside)) / each.max(1);
        width.min(u32::try_from(beside).unwrap_or(u32::MAX).max(1))
    }

    /// Gives the running build the jobs that one which starts now would get, as far as their memory
    /// is free. The room that long work in line keeps is not, and neither is what the launches that
    /// wait could start on.
    fn grow(&mut self) {
        let Some((room, jobs)) = self.growing() else {
            return;
        };
        let unsure = self.turn.as_ref().is_some_and(|turn| turn.unsure > 0);
        if unsure || self.refused.is_some() || self.keeper().is_some() {
            return;
        }
        let wanted = self.compiles(jobs.width.min(self.slots), (jobs.each, jobs.beside));
        let free = self.free(true);
        let waits = self.waiting.values().map(|(.., each)| *each).max();
        let first = self.waiting.len().min(free.slots as usize) as u64;
        let first = first.saturating_mul(self.allowance.charge(waits.unwrap_or(0)));
        let fits = free.bytes.saturating_sub(first) / jobs.each.max(1);
        let more = wanted.saturating_sub(room.jobs);
        self.resize(room.jobs + more.min(u32::try_from(fits).unwrap_or(more)));
    }

    /// What the running build holds and asks for, while its jobs can change.
    fn growing(&self) -> Option<(Room, Jobs)> {
        let turn = self.turn.as_ref()?;
        Some((turn.room, turn.grows?))
    }

    /// The jobs that the running build has now, while they can change.
    pub(super) fn jobs(&self) -> Option<u32> {
        self.growing().map(|(room, _)| room.jobs)
    }

    /// The jobs that the running build has beyond the run's threads. It keeps each, with its memory,
    /// until no compiler uses it.
    pub(super) fn over(&self) -> u32 {
        self.growing().map_or(0, |(room, jobs)| {
            room.jobs.saturating_sub(jobs.width.min(self.slots).max(1))
        })
    }

    /// Sets the jobs of the running build.
    pub(super) fn resize(&mut self, jobs: u32) {
        if let Some(turn) = &mut self.turn
            && let Some(Jobs { each, .. }) = turn.grows
        {
            turn.room.jobs = jobs;
            turn.room.bytes = each.saturating_mul(jobs.into());
            turn.unsure = turn.unsure.min(jobs.saturating_sub(1));
        }
    }

    /// The running build is about to be told of the last `more` of its jobs.
    pub(super) fn tells(&mut self, more: u32) {
        if let Some(turn) = &mut self.turn {
            turn.unsure = more;
        }
    }

    /// The running build was told of its jobs.
    pub(super) fn told(&mut self) {
        if let Some(turn) = &mut self.turn {
            (turn.unsure, turn.most) = (0, turn.most.max(turn.room.jobs));
        }
    }

    /// The build of `member`, which has not started, starts with the jobs that it has by now and never
    /// gets others. Those that it may not know of count for no thread, so the run may have given
    /// their threads away. They go back with their memory, and so does what is beyond the run's threads.
    fn keeps(&mut self, member: &str) -> Result<Room, String> {
        let turn = self.turn.as_ref().filter(|turn| turn.member == member);
        let turn = turn.ok_or("no build holds the turn that is to keep its jobs")?;
        let known = turn.room.jobs.saturating_sub(turn.unsure);
        self.resize(known.min(self.slots).max(1));
        let turn = self.turn.as_mut().ok_or("the build is gone")?;
        (turn.grows, turn.unsure, turn.most) = (None, 0, turn.room.jobs);
        Ok(turn.room)
    }

    /// The jobs of the running build never change: nothing could tell its compilers.
    pub(super) fn fixed(&mut self) {
        if let Some(turn) = &mut self.turn {
            turn.grows = None;
        }
    }

    /// The memory of `processes` that take at most `each` bytes, or all the run has.
    fn suite_bytes(&self, processes: u32, each: u64) -> u64 {
        let all = self.allowance.charge(each).saturating_mul(processes.into());
        all.min(self.allowance.memory)
    }

    /// All that is held now, or by anything but cases.
    fn held(&self, with_cases: bool) -> Room {
        let cases = self.cases.values().filter(|_| with_cases);
        let long = self
            .suites
            .values()
            .chain(self.turn.iter().map(|turn| &turn.room));
        long.chain(cases).fold(Room::default(), |sum, room| Room {
            slots: sum.slots.saturating_add(room.slots),
            bytes: sum.bytes.saturating_add(room.bytes),
            jobs: sum.jobs.saturating_add(room.jobs),
            again: sum.again.saturating_add(room.again),
            guest: false,
        })
    }

    /// The slots and bytes that are free now, or once no case runs when not `now`.
    fn free(&self, now: bool) -> Room {
        let held = self.held(now);
        Room {
            slots: self.slots.saturating_sub(held.slots),
            bytes: self.allowance.memory.saturating_sub(held.bytes),
            ..Room::default()
        }
    }

    fn case(
        &mut self,
        member: &str,
        (place, next): (u32, Next),
        (each, job): (u64, Option<u64>),
    ) -> Result<Answer, String> {
        if self.allowance.charge(each) > self.allowance.memory {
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
        let fits = |free: Room, bytes: u64| free.slots > 0 && free.bytes >= bytes;
        let mut now = self.free(true);
        now.bytes = self.allowance.memory.saturating_add(self.lent);
        now.bytes = now.bytes.saturating_sub(self.held(true).bytes);
        let beyond = now.slots == 0 && job.is_none() && self.may_go_beyond(next);
        now.slots += u32::from(beyond);
        // A process counts for less than it takes only so that no thread of the run stays idle, and
        // a case beyond the threads has none.
        let charge = |each| match beyond {
            true => each,
            false => self.allowance.charge(each),
        };
        let bytes = charge(each);
        let turn = self.turn_of(member, place, next);
        let first = !self.waiting.iter().any(|(place, (member, next, each))| {
            let earlier = self.turn_of(member, *place, *next) > turn;
            earlier && fits(now, charge(*each)) && !(beyond && self.sits_out(*next))
        });
        if self.keeper().is_some() || !first || !fits(now, bytes) {
            self.waiting.insert(place, (member.to_owned(), next, each));
            return Ok(Answer::Wait(match now.slots {
                0 => Lack::Threads,
                _ => Lack::Memory,
            }));
        }
        let job = job.map(|each| self.allowance.charge(each));
        let job = job.filter(|bytes| fits(now, *bytes));
        let bytes = job.unwrap_or(bytes);
        let again = failed(next).into();
        let held = self.cases.entry(member.to_owned()).or_default();
        held.slots += 1;
        held.bytes += bytes;
        held.again += again;
        self.beyond += u32::from(beyond);
        Ok(Answer::Granted(Room {
            slots: 1,
            bytes,
            jobs: job.is_some().into(),
            again,
            guest: beyond && !self.only_cases(),
        }))
    }

    /// Whether the launch `next` may start although every slot is held. While the run has more cases
    /// than threads because it lost some, it has to give those back first.
    fn may_go_beyond(&self, next: Next) -> bool {
        let held = self.held(true);
        let more = self.more.is_some_and(|more| held.slots < more.slots);
        let own = held.slots == self.slots.saturating_add(self.beyond);
        more && own && self.has_room_beyond() && held.again == 0 && !failed(next)
    }

    /// Whether one more case may run beyond the slots: beside other work than cases only a few.
    fn has_room_beyond(&self) -> bool {
        let (some, of) = GUESTS;
        self.only_cases() || self.beyond < self.slots.saturating_mul(some) / of
    }

    /// Whether the waiting `next` keeps no guest back: it needs a slot of its own, and the end of no
    /// case can give it one, because other work holds them all.
    fn sits_out(&self, next: Next) -> bool {
        failed(next) && self.free(false).slots == 0
    }

    /// Whether nothing but cases holds a slot.
    fn only_cases(&self) -> bool {
        self.held(false).slots == 0
    }

    /// Lets one more case than runs now start until `until`, when a case waits although a whole core
    /// was idle. Both the run and the machine must have left one: the run of its own threads, and the
    /// machine of those that all runs share, which are fewer than a run that is alone can borrow.
    /// Otherwise, and when a look measured nothing, no more start beyond the slots, and those that
    /// did run on. Answers whether the cores are idle.
    fn looked(&mut self, busy: Option<Busy>, until: u64) -> bool {
        let one_of =
            |threads: u32, busy: u32| busy.saturating_add(CORE) <= threads.saturating_mul(CORE);
        let idle = busy.is_some_and(|busy| {
            let shared = busy.usual.max(self.slots);
            one_of(self.slots, busy.run) && one_of(shared, busy.machine)
        });
        let held = self.held(true).slots;
        let waits = held >= self.slots && !self.waiting.is_empty() && self.has_room_beyond();
        self.more = (idle && waits).then_some(More {
            slots: held + 1,
            until,
        });
        idle
    }

    /// The loan that the run's work could use, as the answer's bytes: what it holds beyond the run's
    /// own memory, and on `idle` cores what the next case lacks that waits for nothing else.
    fn borrows(&self, idle: bool) -> Answer {
        let held = self.held(true);
        let first = |(place, (member, next, _)): &(&u32, &(String, Next, u64))| {
            self.turn_of(member, **place, *next)
        };
        let starts = idle && self.keeper().is_none();
        let could = |(_, (_, next, _)): &(&u32, &(String, Next, u64))| !self.sits_out(*next);
        let waits = self.waiting.iter().filter(|waits| starts && could(waits));
        let waits = waits.max_by_key(first);
        let next = waits.map_or(0, |(_, (_, next, each))| match held.slots < self.slots {
            true => self.allowance.charge(*each),
            false if self.may_go_beyond(*next) => *each,
            false => 0,
        });
        let bytes = held.bytes.saturating_add(next);
        Answer::Granted(Room {
            bytes: bytes.saturating_sub(self.allowance.memory),
            ..Room::default()
        })
    }

    /// After a slot came back, or the run got more, a case that ran beyond them has one of its own.
    fn within(&mut self) {
        let over = self.held(true).slots.saturating_sub(self.slots);
        self.beyond = self.beyond.min(over);
    }

    /// Where a target stands among those that wait for a slot. The greatest is first.
    fn turn_of(&self, member: &str, place: u32, next: Next) -> impl Ord + use<> {
        let runs = self.cases.get(member).map_or(0, |room| room.slots);
        (next, Reverse(runs), Reverse(place))
    }

    fn case_ended(&mut self, member: &str, room: Room) -> Result<(), String> {
        let fault = || format!("{} bytes came back that nothing held", room.bytes);
        let held = self.cases.get_mut(member).ok_or_else(fault)?;
        held.bytes = held.bytes.checked_sub(room.bytes).ok_or_else(fault)?;
        held.again = held.again.checked_sub(room.again).ok_or_else(fault)?;
        held.slots -= 1;
        if held.slots == 0 {
            let left = self.cases.remove(member).map_or(0, |room| room.bytes);
            if left > 0 {
                return Err(format!("{left} bytes of ended launches did not come back"));
            }
        }
        self.within();
        Ok(())
    }

    /// Sets the run's threads to `slots`, when given.
    fn width(&mut self, slots: Option<u32>) {
        let slots = slots.map_or(self.slots, |slots| slots.max(1));
        // A core that was idle for more threads says nothing for fewer.
        self.more.take_if(|_| slots < self.slots);
        self.slots = slots;
        self.within();
    }

    /// How many threads are in use: a slot for each test process that has one, and the compiler jobs of
    /// the build beyond the slots it holds itself. Jobs that it may not know of keep no thread in the
    /// run.
    pub(super) fn in_use(&self) -> u32 {
        let jobs = self.turn.as_ref().map_or(0, |turn| {
            let own = turn.room.slots.saturating_add(turn.unsure);
            turn.room.jobs.saturating_sub(own)
        });
        let slots = self.held(true).slots.saturating_sub(self.beyond);
        slots.saturating_add(jobs)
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

    /// Takes back what the long work of `member` holds, and says the most jobs that a build had.
    fn long_ended(&mut self, member: &str) -> Room {
        let turn = self.turn.take_if(|turn| turn.member == member);
        self.suites.remove(member);
        self.line.retain(|_, (who, ..)| who != member);
        self.within();
        Room {
            jobs: turn.map_or(0, |turn| turn.most),
            ..Room::default()
        }
    }

    fn gone(&mut self, member: &str) {
        self.cases.remove(member);
        self.long_ended(member);
        self.held.remove(member);
        self.waiting.retain(|_, (who, ..)| who != member);
    }
}

/// Whether `next` is a case that failed the last time, so this run repeats it.
fn failed(next: Next) -> bool {
    matches!(next, Next::Case { failed: true, .. })
}

/// The most jobs that a build asks for, when they can change while it runs. A call that also runs
/// what it builds holds a slot for each job, and those tests know the width they started with.
fn grows(work: Long) -> Option<u32> {
    match work {
        Long::Build {
            width,
            slots: 0,
            grows: true,
            ..
        } => Some(width),
        _ => None,
    }
}

fn is_suite(work: Long) -> bool {
    matches!(work, Long::Suite { .. })
}

#[cfg(test)]
mod tests;
