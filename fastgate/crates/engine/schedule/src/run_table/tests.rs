//! Walks through every order in which a run's work asks, ends and dies, and in which its
//! coordinator settles a dead worker, and checks the rules in every state on the way.

use super::*;
use std::collections::BTreeSet;

mod grow;
mod idle;
mod order;
mod refill;
mod retry;
mod suite;

const MIB: u64 = 1 << 20;
const ANY: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};
const JOB: u64 = 2048 * MIB;
const CASE: u64 = 1536 * MIB;

fn gate(memory: u64) -> Allowance {
    Allowance { memory, most: None }
}

fn table(memory: u64, slots: u32) -> Table {
    Table::new(gate(memory), slots)
}

fn build(place: u32, width: u32) -> Ask<'static> {
    doctests(place, width, 0)
}

/// A build that starts with the jobs that fit beside the running cases.
fn soon(place: u32, width: u32) -> Ask<'static> {
    let build = Long::Build {
        width,
        slots: 0,
        each: JOB,
        beside: CASE,
        yields: false,
        grows: Grows::Surely,
    };
    long(place, build)
}

/// A Cargo call that also runs what it builds, on `slots`.
fn doctests(place: u32, width: u32, slots: u32) -> Ask<'static> {
    let build = Long::Build {
        width,
        slots,
        each: JOB,
        beside: CASE,
        yields: false,
        grows: Grows::Perhaps,
    };
    long(place, build)
}

/// A build that still leaves the turn to an earlier target that may be about to build.
fn yielding(place: u32, width: u32) -> Ask<'static> {
    let build = Long::Build {
        width,
        slots: 0,
        each: JOB,
        beside: CASE,
        yields: true,
        grows: Grows::Perhaps,
    };
    long(place, build)
}

fn suite(place: u32, slots: u32, bytes: u64) -> Ask<'static> {
    let (processes, each) = (1, bytes);
    long(
        place,
        Long::Suite {
            slots,
            processes,
            each,
        },
    )
}

fn long(place: u32, work: Long) -> Ask<'static> {
    Ask::Long {
        place,
        work,
        passes: false,
    }
}

fn case(place: u32) -> Ask<'static> {
    Ask::Case {
        ready: 1,
        next: ANY,
        place,
        each: CASE,
        job: None,
    }
}

const CASE_ENDED: Ask<'static> = Ask::CaseEnded {
    room: Room {
        slots: 1,
        bytes: CASE,
        jobs: 0,
        again: 0,
        guest: false,
        extra: false,
        saving: None,
        before: None,
        at_once: 0,
        overlapped: false,
    },
};

/// A look at cores that nothing uses.
const IDLE: Ask<'static> = Ask::Look {
    busy: Some(Busy {
        run: 0,
        machine: 0,
        usual: 0,
    }),
    until: Some(0),
};

/// Asks once and keeps the table that comes back.
fn granted(table: &mut Table, member: &str, ask: Ask<'_>) -> Option<Room> {
    let (next, answer) = table.next(member, ask).expect("an answer");
    *table = next;
    match answer {
        Answer::Granted(room) => Some(room),
        Answer::Wait(_) => None,
    }
}

/// The compiler jobs of a build that starts now.
fn jobs(table: &mut Table, member: &str, ask: Ask<'_>) -> Option<u32> {
    granted(table, member, ask).map(|room| room.jobs)
}

fn starts(table: &mut Table, member: &str, ask: Ask<'_>) -> bool {
    granted(table, member, ask).is_some()
}

/// One piece of work: the member whose worker does it, and what it asks.
type Actor = (&'static str, Ask<'static>);

/// Where a piece of work stands. What it really uses is what counts, not what the table says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum At {
    Asks,
    /// Its processes run and use this.
    Runs(Room),
    /// It ended, was told that nothing may start, or died before it started.
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Worker {
    Lives,
    /// It died, and what it started may still run.
    Died,
    Settled,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct World {
    table: Table,
    at: Vec<At>,
    workers: BTreeMap<&'static str, Worker>,
    lost: bool,
    /// The most threads that the run's lease has at any time.
    threads: u32,
    /// The threads and the memory that the lease still gets, before it shrinks.
    gets: Option<(u32, Allowance)>,
    /// Whether the run's lease has not shrunk yet.
    wide: bool,
    looks: Looks,
    /// Whether a build can keep its jobs from any time on.
    keeps: bool,
    /// What the queue charges the run for beside its own memory.
    charged: u64,
}

/// What the looks at the cores do at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Looks {
    Nothing,
    /// They find them idle.
    Idle,
    /// So too, and a loan comes and goes.
    Lend,
}

fn is_build(ask: &Ask<'_>) -> bool {
    matches!(
        ask,
        Ask::Long {
            work: Long::Build { .. },
            ..
        }
    )
}

impl World {
    fn new(table: Table, actors: &[Actor], looks: Looks) -> Self {
        Self {
            threads: table.slots,
            gets: None,
            table,
            at: vec![At::Asks; actors.len()],
            workers: actors.iter().map(|(m, _)| (*m, Worker::Lives)).collect(),
            lost: false,
            wide: true,
            looks,
            keeps: false,
            charged: 0,
        }
    }

    /// The world of a run that gets wider, up to `threads` and `memory`, at any time.
    fn growing(self, (threads, allowance): (u32, Allowance)) -> Self {
        Self {
            threads,
            gets: Some((threads, allowance)),
            keeps: true,
            ..self
        }
    }

    /// The world in which the running build's compilers use every job that the table gives it.
    fn uses_its_jobs(mut self, actors: &[Actor]) -> Self {
        let Some(turn) = &self.table.turn else {
            return self;
        };
        for ((member, ask), at) in actors.iter().zip(&mut self.at) {
            if let At::Runs(room) = at
                && is_build(ask)
                && turn.member == *member
            {
                *room = turn.room;
            }
        }
        self
    }

    /// The launches that run of the member whose work is `n`.
    fn launches(&self, actors: &[Actor], n: usize) -> u32 {
        let all = actors.iter().zip(&self.at);
        let own = all.filter(|((member, ask), at)| {
            *member == actors[n].0 && matches!((ask, at), (Ask::Case { .. }, At::Runs(_)))
        });
        own.count() as u32
    }

    /// The world after the work `n` asked, and whether it got an answer other than "not now".
    fn asked(&self, actors: &[Actor], n: usize) -> (Self, bool) {
        let mut next = self.clone();
        match self.table.next(actors[n].0, actors[n].1) {
            Ok((table, answer)) => {
                next.table = table;
                let Answer::Granted(room) = answer else {
                    return (next, false);
                };
                assert!(!self.lost, "something started after a loss: {self:?}");
                if matches!(actors[n].1, Ask::Case { .. }) {
                    assert_eq!(room.at_once, self.launches(actors, n) + 1, "{self:?}");
                }
                // The count changes nothing that follows, so it makes no other world.
                next.at[n] = At::Runs(Room { at_once: 0, ..room });
                let slots = next.used().slots;
                let within = room.slots == 0 || slots <= next.table.slots + next.table.beyond;
                assert!(within, "{slots} after a start: {next:?}");
            }
            Err(why) => {
                assert!(self.lost, "{why}: {self:?}");
                next.at[n] = At::Over;
            }
        }
        (next, true)
    }

    /// The world after the run asked for a loan of `wanted` bytes in all, or gave back the rest. The
    /// queue charges it before the work hears of more, and after it heard of less.
    fn lent(&self, wanted: u64) -> Self {
        let mut next = self.clone();
        let (table, answer) = self
            .table
            .next("coordinator", Ask::Lent { bytes: wanted })
            .unwrap();
        let Answer::Granted(uses) = answer else {
            panic!("a loan waits for nothing: {self:?}");
        };
        next.table = table;
        next.charged = wanted.max(uses.bytes);
        assert!(next.charged <= self.charged.max(wanted), "{self:?}");
        next
    }

    fn told(&self, member: &str, ask: Ask<'_>) -> Self {
        let mut next = self.clone();
        next.table = self.table.next(member, ask).expect("taken back").0;
        next
    }

    /// Every world one event away.
    fn after(&self, actors: &[Actor]) -> Vec<Self> {
        let mut worlds = Vec::new();
        for (n, (member, work)) in actors.iter().enumerate() {
            match (self.workers[member], self.at[n]) {
                (Worker::Lives, At::Asks) => worlds.push(self.asked(actors, n).0),
                (Worker::Lives, At::Runs(room)) => {
                    let ended = match work {
                        Ask::Case { .. } => Ask::CaseEnded { room },
                        _ => Ask::LongEnded,
                    };
                    let mut next = self.told(member, ended);
                    next.at[n] = At::Over;
                    worlds.push(next);
                }
                _ => {}
            }
        }
        for (member, worker) in &self.workers {
            let of = |n: &usize| actors[*n].0 == *member;
            let own: Vec<usize> = (0..actors.len()).filter(of).collect();
            match worker {
                Worker::Lives => {
                    let mut next = self.clone();
                    next.workers.insert(member, Worker::Died);
                    for n in own.iter().filter(|n| self.at[**n] == At::Asks) {
                        next.at[*n] = At::Over;
                    }
                    worlds.push(next);
                }
                Worker::Died => {
                    let mut gone = self.told(member, Ask::Gone);
                    let mut lost = self.told(member, Ask::Lost { why: "not shown" });
                    lost.lost = true;
                    for n in own {
                        gone.at[n] = At::Over;
                    }
                    for mut next in [gone, lost] {
                        next.workers.insert(member, Worker::Settled);
                        worlds.push(next);
                    }
                }
                Worker::Settled => {}
            }
        }
        if self.looks != Looks::Nothing {
            worlds.push(self.told("coordinator", IDLE));
        }
        if self.looks == Looks::Lend {
            worlds.push(self.lent(if self.charged > 0 { 0 } else { CASE }));
        }
        if let Some((slots, allowance)) = self.gets {
            let mut next = self.clone();
            next.gets = None;
            next.table = next.table.raised(allowance);
            worlds.push(next.told("coordinator", Ask::Width { slots: Some(slots) }));
        }
        worlds.extend(self.after_the_build());
        if self.wide {
            let mut next = self.told("coordinator", Ask::Width { slots: Some(1) });
            (next.wide, next.gets) = (false, None);
            worlds.push(next);
        }
        // Whoever gave the running build more jobs can die before it told of them.
        let untold = worlds.iter().filter_map(|world| {
            let more = world.table.jobs()?.checked_sub(self.table.jobs()?)?;
            let mut next = world.clone();
            next.table.tells(more);
            (more > 0).then_some(next)
        });
        worlds.extend(untold.collect::<Vec<_>>());
        let used = worlds.into_iter();
        used.map(|world| world.uses_its_jobs(actors)).collect()
    }

    /// The threads that the running build's jobs keep in the run.
    fn build_threads(&self) -> u32 {
        let jobs = |turn: &Turn| turn.room.jobs - turn.unsure;
        self.table.turn.as_ref().map_or(0, jobs)
    }

    /// Every world that one event of the running build leads to.
    fn after_the_build(&self) -> Vec<Self> {
        let mut worlds = Vec::new();
        if self.keeps
            && !self.lost
            && let Some(turn) = &self.table.turn
            && turn.grows.is_some()
            && self.workers[&*turn.member] == Worker::Lives
        {
            worlds.push(self.told(&turn.member, Ask::Keeps));
        }
        // A compiler ends, and the token it had goes to the run instead of the next one.
        if self.table.over() > 0 {
            let mut next = self.clone();
            let jobs = next.table.jobs().expect("a build that can change");
            next.table.resize(jobs - 1);
            worlds.push(next);
        }
        worlds
    }

    /// Whether some work still asks although nothing that runs or is settled later can help it.
    fn stuck(&self, actors: &[Actor]) -> bool {
        let runs = |n: usize| matches!(self.at[n], At::Runs(_));
        let helps = |n: usize| self.workers[actors[n].0] == Worker::Lives && runs(n);
        if self.workers.values().any(|worker| *worker == Worker::Died)
            || (0..actors.len()).any(helps)
        {
            return false;
        }
        let asks: Vec<usize> = (0..actors.len())
            .filter(|n| self.at[*n] == At::Asks)
            .collect();
        let mut world = self.clone();
        // Work first stands in line, so everyone asks twice.
        for n in [asks.clone(), asks.clone()].concat() {
            let (next, answered) = world.asked(actors, n);
            if answered {
                return false;
            }
            world = next;
        }
        !asks.is_empty()
    }

    /// What all that runs uses.
    fn used(&self) -> Room {
        let mut used = Room::default();
        for at in &self.at {
            if let At::Runs(room) = at {
                used.slots += room.slots;
                used.bytes += room.bytes;
            }
        }
        used
    }

    /// The build that runs holds no more than one that started now would get, and a case for which
    /// that one would leave room starts beside it. A suite that started later took what was left.
    fn leaves_what_a_new_build_would(&self, actors: &[Actor]) {
        let is_turn = |member: &str| {
            let turn = self.table.turn.as_ref();
            turn.is_some_and(|turn| turn.member == member && turn.grows.is_some())
        };
        let build = |((member, ask), _): &(&Actor, &At)| is_build(ask) && is_turn(member);
        let Some(((member, ask), _)) = actors.iter().zip(&self.at).find(build) else {
            return;
        };
        if self.lost || self.table.over() > 0 || !self.table.suites.is_empty() {
            return;
        }
        let mut fresh = Table::new(self.table.allowance, self.table.slots);
        let gets = jobs(&mut fresh, member, *ask).expect("nothing else runs");
        let holds = self.table.jobs().expect("its jobs can change");
        assert!(holds <= gets, "{holds} and not {gets} jobs: {self:?}");
        let asks = |n: &usize| {
            let (member, ask) = &actors[*n];
            let lives = self.workers[member] == Worker::Lives && self.at[*n] == At::Asks;
            lives && matches!(ask, Ask::Case { .. })
        };
        let cases: Vec<usize> = (0..actors.len()).filter(asks).collect();
        let first = cases.first().map(|n| actors[*n]);
        let room = first.is_some_and(|(member, ask)| starts(&mut fresh, member, ask));
        // What a dead worker waited for counts until the worker is settled.
        let settled = self.workers.values().all(|worker| *worker != Worker::Died);
        if room && settled && self.table.cases.is_empty() && self.table.line.is_empty() {
            let mut starts = cases.iter().map(|n| self.asked(actors, *n).1);
            assert!(starts.any(|started| started), "no case starts: {self:?}");
        }
    }

    fn check(&self, actors: &[Actor]) {
        let Room { bytes, slots, .. } = self.used();
        let most = self.table.allowance.memory + self.charged;
        assert!(bytes <= most, "{bytes}: {self:?}");
        // What ran when the run shrank goes on, so the table can hold more than its slots. So does a
        // case that the idle cores let start.
        let beyond = self.table.beyond;
        assert!(slots <= self.threads + beyond, "{slots}: {self:?}");
        if beyond > 0 {
            let cases = actors.iter().zip(&self.at).filter(|((_, ask), at)| {
                matches!(ask, Ask::Case { .. }) && matches!(at, At::Runs(_))
            });
            assert!(cases.count() as u32 > beyond, "{self:?}");
        }
        assert!(self.table.slots <= self.threads, "it grew: {self:?}");
        let builds = actors.iter().zip(&self.at);
        let builds = builds.filter(|((_, ask), at)| is_build(ask) && matches!(at, At::Runs(_)));
        assert!(builds.count() <= 1, "two builds run: {self:?}");
        assert!(!self.stuck(actors), "nothing can go on: {self:?}");
        self.leaves_what_a_new_build_would(actors);
        let over = self.at.iter().all(|at| *at == At::Over);
        let died = self.workers.values().any(|worker| *worker == Worker::Died);
        if over && !died && !self.lost {
            assert_eq!(self.table.held(true), Room::default(), "{self:?}");
            assert_eq!(self.table.beyond, 0, "{self:?}");
            assert!(self.table.line.is_empty() && self.table.waiting.is_empty());
        }
    }
}

/// Visits every world that `actors` can reach, and returns them.
fn walk(table: Table, actors: &[Actor], looks: Looks) -> BTreeSet<World> {
    walk_from(World::new(table, actors, looks), actors)
}

/// [`walk`] from the world `start`.
fn walk_from(start: World, actors: &[Actor]) -> BTreeSet<World> {
    let mut seen = BTreeSet::from([start.clone()]);
    let mut left = vec![start];
    while let Some(world) = left.pop() {
        world.check(actors);
        for next in world.after(actors) {
            // The run gives away each thread that nothing keeps.
            let most = world.build_threads().max(next.table.slots);
            assert!(next.build_threads() <= most, "{world:?} to {next:?}");
            if seen.insert(next.clone()) {
                left.push(next);
            }
        }
    }
    seen
}

/// What the work of a run that is no gate shares, on `slots` threads.
fn plain_run(memory: u64, slots: u64) -> Allowance {
    let most = Some(memory / slots);
    Allowance { memory, most }
}

/// Walks through every order of `actors` on a run that is short of memory, on one that has plenty and
/// on a plain one, each with a thread for one test and for three, and with idle cores on one of two
/// threads.
fn holds(actors: &[Actor]) {
    let plain = Allowance {
        memory: 4096 * MIB,
        most: Some(512 * MIB),
    };
    let amounts = [2048, 4096, 9216].map(|mib| gate(mib * MIB));
    for allowance in amounts.into_iter().chain([plain]) {
        for slots in [1, 3] {
            let count = walk(Table::new(allowance, slots), actors, Looks::Nothing).len();
            assert!(count > 100, "{count}");
        }
    }
    walk(Table::new(amounts[2], 2), actors, Looks::Idle);
    let narrow = World::new(Table::new(amounts[1], 1), actors, Looks::Nothing);
    walk_from(narrow.growing((3, amounts[2])), actors);
}

fn small(place: u32) -> Ask<'static> {
    suite(place, 1, 1024 * MIB)
}

fn wide(place: u32) -> Ask<'static> {
    suite(place, 3, 9 * 1024 * MIB)
}

#[test]
fn no_order_of_two_builds_and_their_cases_breaks_a_rule() {
    holds(&[
        ("a", build(0, 4)),
        ("a", case(0)),
        ("b", build(1, 2)),
        ("b", case(1)),
    ]);
}

#[test]
fn no_order_of_a_build_doctests_and_a_suite_breaks_a_rule() {
    holds(&[
        ("a", build(0, 4)),
        ("b", doctests(1, 2, 4)),
        ("b", case(1)),
        ("s", small(2)),
    ]);
}

#[test]
fn no_order_of_two_suites_and_a_build_breaks_a_rule() {
    holds(&[
        ("a", build(1, 4)),
        ("s", wide(0)),
        ("t", small(2)),
        ("b", case(3)),
    ]);
}

#[test]
fn no_order_of_two_suites_and_cases_breaks_a_rule() {
    holds(&[
        ("s", suite(1, 2, 1536 * MIB)),
        ("a", case(0)),
        ("t", small(2)),
        ("b", case(3)),
    ]);
}

#[test]
fn no_order_of_a_wide_suite_and_cases_breaks_a_rule() {
    holds(&[
        ("s", wide(1)),
        ("a", case(0)),
        ("b", case(2)),
        ("b", case(2)),
    ]);
}

fn ranked(place: u32, next: Next) -> Ask<'static> {
    Ask::Case {
        ready: 1,
        next,
        place,
        each: CASE,
        job: None,
    }
}

const SHORT: Takes = Takes::Millis(1);
const LONG: Takes = Takes::Millis(90_000);

/// Cases of every rank beside a suite: whoever goes first, none is left waiting.
#[test]
fn no_order_of_cases_with_other_ranks_breaks_a_rule() {
    let case = |failed, takes| Next::Case { failed, takes };
    holds(&[
        ("a", ranked(0, case(false, SHORT))),
        ("b", ranked(1, case(false, LONG))),
        ("c", ranked(2, case(true, SHORT))),
        ("s", small(3)),
    ]);
}

#[test]
fn no_order_of_a_listing_cases_and_a_build_breaks_a_rule() {
    let case = |takes| Next::Case {
        failed: false,
        takes,
    };
    holds(&[
        ("a", ranked(0, case(LONG))),
        ("b", ranked(1, Next::Listing)),
        ("c", ranked(2, case(Takes::Unknown))),
        ("d", build(3, 2)),
    ]);
}

#[test]
fn no_order_of_doctests_beside_cases_breaks_a_rule() {
    let beside = Ask::Case {
        ready: 1,
        next: ANY,
        place: 0,
        each: CASE,
        job: Some(JOB),
    };
    holds(&[
        ("a", beside),
        ("b", case(1)),
        ("s", small(2)),
        ("c", doctests(3, 2, 2)),
    ]);
}

/// The memory of the run is used up before its two threads and an idle core are, and a loan comes and
/// goes at any time: beside a build, beside a doctest call, and with cases of every rank.
#[test]
fn no_order_of_loans_breaks_a_rule() {
    let rank = |place, failed, takes| ranked(place, Next::Case { failed, takes });
    let beside = Ask::Case {
        ready: 1,
        next: ANY,
        place: 0,
        each: CASE,
        job: Some(JOB),
    };
    let lists: [(u64, &[Actor]); 3] = [
        (
            2 * CASE,
            &[("a", build(0, 4)), ("a", case(0)), ("b", case(1))],
        ),
        (2 * CASE, &[("a", beside), ("b", case(1)), ("b", case(1))]),
        (
            CASE,
            &[
                ("a", rank(0, false, SHORT)),
                ("b", rank(1, false, LONG)),
                ("c", rank(2, true, SHORT)),
            ],
        ),
    ];
    for (memory, actors) in lists {
        let worlds = walk(Table::new(gate(memory), 2), actors, Looks::Lend);
        let borrowed = |world: &World| world.used().bytes > memory;
        assert!(worlds.iter().any(borrowed), "{actors:?}");
    }
}

/// A run that became narrower holds the builds of workers it started before to its new width. A
/// build that runs keeps its jobs until its compilers end, and a wider run lets the next one be wider
/// again.
#[test]
fn a_build_starts_within_the_width_the_run_has_by_then() {
    let mut table = table(64 * JOB, 16);
    let width = |table: &mut Table, slots| {
        let room = granted(table, "run", Ask::Width { slots });
        room.expect("an answer").slots
    };
    assert_eq!(jobs(&mut table, "a", build(0, 16)), Some(16));
    assert_eq!(width(&mut table, Some(6)), 16, "it keeps its jobs");
    granted(&mut table, "a", Ask::LongEnded);
    assert_eq!(width(&mut table, None), 0);
    assert_eq!(jobs(&mut table, "b", build(1, 16)), Some(6));
    granted(&mut table, "b", Ask::LongEnded);
    width(&mut table, Some(12));
    assert_eq!(jobs(&mut table, "c", build(2, 16)), Some(12));
}

/// A build's jobs run beside the cases, and a call that runs doctests holds a slot for each job.
#[test]
fn the_threads_in_use_are_every_slot_and_the_jobs_of_a_build() {
    let mut table = table(64 * JOB, 8);
    let used = |table: &mut Table| {
        let room = granted(table, "run", Ask::Width { slots: None });
        room.expect("an answer").slots
    };
    assert!(starts(&mut table, "a", case(0)));
    assert!(starts(&mut table, "s", suite(1, 2, JOB)));
    assert_eq!(used(&mut table), 3);
    assert_eq!(jobs(&mut table, "b", doctests(2, 6, 4)), Some(4));
    assert_eq!(used(&mut table), 3 + 4);
    granted(&mut table, "b", Ask::LongEnded);
    assert_eq!(jobs(&mut table, "b", build(2, 6)), Some(6));
    assert_eq!(used(&mut table), 3 + 6);
}

/// A run that lends its cases more slots takes back those that no case uses at once. The others
/// count as in use until the case on each ended, also when the worker of that case was killed.
#[test]
fn a_run_takes_back_free_slots_at_once_and_the_others_as_their_cases_end() {
    let mut table = table(64 * JOB, 2);
    let width = |table: &mut Table, slots| {
        let room = granted(table, "run", Ask::Width { slots });
        room.expect("an answer").slots
    };
    let start = |table: &mut Table, member: &str, place, asked| {
        let asks = (0..asked).filter(|_| starts(table, member, case(place)));
        asks.count()
    };
    assert_eq!(start(&mut table, "a", 0, 2), 2);
    assert_eq!(width(&mut table, Some(6)), 2);
    assert_eq!(start(&mut table, "b", 1, 3), 3, "on the slots it was lent");
    assert_eq!(width(&mut table, Some(2)), 5, "one of the four came back");
    for left in [4, 3] {
        granted(&mut table, "a", CASE_ENDED);
        assert_eq!(width(&mut table, None), left);
        assert_eq!(start(&mut table, "a", 0, 1), 0);
    }
    granted(&mut table, "b", Ask::Gone);
    assert_eq!(width(&mut table, None), 0, "its worker is shown gone");
    assert_eq!(start(&mut table, "a", 0, 3), 2);
}

/// Threads alone let no more cases run than the memory holds, and memory alone no more than there
/// are threads.
#[test]
fn a_run_that_grows_runs_more_cases_once_it_has_the_memory_for_them_too() {
    let mut table = table(CASE, 1);
    let start = |table: &mut Table| starts(table, "a", case(0));
    assert!(start(&mut table) && !start(&mut table));
    granted(&mut table, "run", Ask::Width { slots: Some(3) });
    assert!(!start(&mut table), "no memory");
    table = table.raised(gate(4 * CASE));
    assert!(start(&mut table) && start(&mut table));
    assert!(!start(&mut table), "no thread");
    assert_eq!(table.raised(gate(CASE)), table, "it never shrinks");
}

/// A target that comes after another one builds and lists its tests ahead of its turn. It keeps no
/// slot from the others meanwhile.
#[test]
fn a_held_target_builds_and_lists_but_runs_no_test() {
    let mut table = table(64 * JOB, 1);
    let list = Ask::Case {
        ready: 1,
        place: 0,
        next: Next::Listing,
        each: CASE,
        job: None,
    };
    granted(&mut table, "later", Ask::Starts { place: 0 });
    granted(&mut table, "later", Ask::Holds(true));
    assert_eq!(jobs(&mut table, "later", build(0, 1)), Some(1));
    granted(&mut table, "later", Ask::LongEnded);
    assert!(starts(&mut table, "later", list));
    granted(&mut table, "later", CASE_ENDED);
    assert!(!starts(&mut table, "later", case(0)));
    assert!(!starts(&mut table, "later", doctests(0, 1, 1)));
    assert!(starts(&mut table, "first", case(1)), "it stands in no line");
    granted(&mut table, "first", CASE_ENDED);
    granted(&mut table, "later", Ask::Holds(false));
    assert!(starts(&mut table, "later", case(0)));
}

mod memory;
