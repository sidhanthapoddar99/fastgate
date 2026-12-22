//! Walks through every order in which a run's work asks, ends and dies, and in which its
//! coordinator settles a dead worker, and checks the rules in every state on the way.

use super::*;
use std::collections::BTreeSet;

const MIB: u64 = 1 << 20;
const JOB: u64 = 2048 * MIB;
const CASE: u64 = 1536 * MIB;

fn gate(memory: u64) -> Allowance {
    Allowance { memory, most: None }
}

#[derive(Debug, Clone, Copy)]
enum Work {
    Build { place: u32, width: u32 },
    Case,
    Suite { processes: u32 },
}

/// One piece of work, and the member whose worker does it.
type Actor = (&'static str, Work);

/// Where a piece of work stands. What it really uses is what counts, not what the table says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum At {
    Asks,
    /// Its processes run and use this much.
    Runs(u64),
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
}

/// A build that waited long enough for the silent ones.
fn build(place: u32, width: u32) -> Ask<'static> {
    Ask::Build {
        place,
        width,
        yields: false,
    }
}

fn ask(table: &Table, (member, work): Actor) -> Result<(Table, Answer), String> {
    let ask = match work {
        Work::Build { place, width } => build(place, width),
        Work::Case => Ask::Case { each: CASE },
        Work::Suite { processes } => Ask::Suite {
            processes,
            each: 1024 * MIB,
        },
    };
    table.next(member, ask)
}

impl World {
    fn new(allowance: Allowance, actors: &[Actor]) -> Self {
        Self {
            table: Table::new(allowance, JOB, CASE),
            at: vec![At::Asks; actors.len()],
            workers: actors.iter().map(|(m, _)| (*m, Worker::Lives)).collect(),
            lost: false,
        }
    }

    /// The world after the work `n` asked, and whether it got an answer other than "not now".
    fn asked(&self, actors: &[Actor], n: usize) -> (Self, bool) {
        let mut next = self.clone();
        match ask(&self.table, actors[n]) {
            Ok((table, answer)) => {
                next.table = table;
                let Answer::Granted(got) = answer else {
                    return (next, false);
                };
                assert!(!self.lost, "something started after a loss: {self:?}");
                next.at[n] = At::Runs(match actors[n].1 {
                    Work::Build { .. } => got * JOB,
                    _ => got,
                });
            }
            Err(why) => {
                assert!(self.lost, "{why}: {self:?}");
                next.at[n] = At::Over;
            }
        }
        (next, true)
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
                (Worker::Lives, At::Runs(bytes)) => {
                    let mut next = match work {
                        Work::Build { .. } => self.told(member, Ask::BuildEnded),
                        Work::Case => self.told(member, Ask::CaseEnded { bytes }),
                        Work::Suite { .. } => self.told(member, Ask::Gone),
                    };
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
        // A build first stands in line, so everyone asks twice.
        for n in [asks.clone(), asks.clone()].concat() {
            let (next, answered) = world.asked(actors, n);
            if answered {
                return false;
            }
            world = next;
        }
        !asks.is_empty()
    }

    fn check(&self, actors: &[Actor]) {
        let used = |at: &At| if let At::Runs(bytes) = at { *bytes } else { 0 };
        let total: u64 = self.at.iter().map(used).sum();
        assert!(total <= self.table.allowance.memory, "{total}: {self:?}");
        let builds = actors.iter().zip(&self.at).filter(|((_, work), at)| {
            matches!(work, Work::Build { .. }) && matches!(at, At::Runs(_))
        });
        assert!(builds.count() <= 1, "two builds run: {self:?}");
        assert!(!self.stuck(actors), "nothing can go on: {self:?}");
        let over = self.at.iter().all(|at| *at == At::Over);
        let died = self.workers.values().any(|worker| *worker == Worker::Died);
        if over && !died && !self.lost {
            assert_eq!(self.table.held(), 0, "{self:?}");
            assert!(self.table.turn.is_none() && self.table.line.is_empty());
        }
    }
}

/// Visits every world that `actors` can reach, and returns how many there are.
fn walk(allowance: Allowance, actors: &[Actor]) -> usize {
    let start = World::new(allowance, actors);
    let mut seen = BTreeSet::from([start.clone()]);
    let mut left = vec![start];
    while let Some(world) = left.pop() {
        world.check(actors);
        for next in world.after(actors) {
            if seen.insert(next.clone()) {
                left.push(next);
            }
        }
    }
    seen.len()
}

const A: Work = Work::Build { place: 0, width: 4 };
const B: Work = Work::Build { place: 1, width: 2 };

#[test]
fn no_order_of_work_and_deaths_breaks_a_rule() {
    let plain = Allowance {
        memory: 4096 * MIB,
        most: Some(512 * MIB),
    };
    let amounts = [2048, 3072, 4096, 9216].map(|mib| gate(mib * MIB));
    for allowance in amounts.into_iter().chain([plain]) {
        let suite = Work::Suite { processes: 2 };
        let worlds = [
            walk(
                allowance,
                &[("a", A), ("a", Work::Case), ("b", B), ("b", Work::Case)],
            ),
            walk(
                allowance,
                &[("a", A), ("b", B), ("b", Work::Case), ("s", suite)],
            ),
            walk(
                allowance,
                &[
                    ("a", A),
                    ("s", Work::Suite { processes: 9 }),
                    ("t", suite),
                    ("b", Work::Case),
                ],
            ),
        ];
        assert!(worlds.iter().all(|count| *count > 100), "{worlds:?}");
    }
}

fn granted(table: &mut Table, member: &str, ask: Ask<'_>) -> Option<u64> {
    let (next, answer) = table.next(member, ask).expect("an answer");
    *table = next;
    match answer {
        Answer::Granted(got) => Some(got),
        Answer::Wait => None,
    }
}

#[test]
fn the_first_started_target_in_line_builds_next() {
    let mut table = Table::new(gate(16 << 30), JOB, CASE);
    let ask = |place| build(place, 8);
    assert_eq!(granted(&mut table, "a", ask(5)), Some(7));
    assert_eq!(granted(&mut table, "c", ask(2)), None);
    assert_eq!(granted(&mut table, "b", ask(1)), None);
    granted(&mut table, "a", Ask::BuildEnded);
    assert_eq!(granted(&mut table, "c", ask(2)), None, "b goes first");
    assert_eq!(granted(&mut table, "b", ask(1)), Some(7));
}

/// A free turn stays free for a target that started earlier and has not asked yet, until that one
/// asks for anything or ends, or the build has waited long enough. A later target holds up no one.
#[test]
fn a_build_gives_way_to_an_earlier_target_that_is_still_silent() {
    let yields = |place| Ask::Build {
        place,
        width: 8,
        yields: true,
    };
    let started = || {
        let mut table = Table::new(gate(16 << 30), JOB, CASE);
        for (member, place) in [("long", 0), ("short", 1), ("last", 2)] {
            granted(&mut table, member, Ask::Starts { place });
        }
        assert_eq!(granted(&mut table, "short", yields(1)), None);
        table
    };
    let mut table = started();
    assert_eq!(granted(&mut table, "long", yields(0)), Some(7));
    assert_eq!(granted(&mut table, "short", yields(1)), None);
    granted(&mut table, "long", Ask::BuildEnded);
    assert_eq!(granted(&mut table, "short", yields(1)), Some(7));
    for speaks in [Ask::Case { each: CASE }, Ask::Quiet, Ask::Gone] {
        let mut table = started();
        granted(&mut table, "long", speaks);
        assert!(
            granted(&mut table, "short", yields(1)).is_some(),
            "{speaks:?}"
        );
    }
    let mut table = started();
    assert_eq!(granted(&mut table, "short", build(1, 8)), Some(7));
    granted(&mut table, "short", Ask::BuildEnded);
    let next = granted(&mut table, "last", yields(2));
    assert_eq!(next, Some(7), "one build waited for it, and no other does");
}

/// A build leaves room for one case, such as one whose program Cargo has already linked, and
/// always has one job.
#[test]
fn a_build_leaves_room_for_one_case() {
    for (memory, width, jobs) in [
        (16 << 30, 8, 7),
        (8 << 30, 4, 3),
        (4 << 30, 2, 1),
        (JOB, 1, 1),
    ] {
        let mut table = Table::new(gate(memory), JOB, CASE);
        let build = build(0, width);
        assert_eq!(granted(&mut table, "a", build), Some(jobs), "{memory}");
    }
    let mut table = Table::new(gate(16 << 30), JOB, CASE);
    granted(&mut table, "a", build(0, 8));
    let case = Ask::Case { each: CASE };
    assert_eq!(
        granted(&mut table, "a", case),
        Some(CASE),
        "beside the build"
    );
}

#[test]
fn a_build_waits_for_the_cases_and_lets_no_new_one_start() {
    let mut table = Table::new(gate(9 << 30), JOB, CASE);
    let (case, build) = (Ask::Case { each: CASE }, build(0, 8));
    for _ in 0..3 {
        assert_eq!(granted(&mut table, "b", case), Some(CASE));
    }
    assert_eq!(granted(&mut table, "a", build), None, "4.5 GiB are held");
    assert_eq!(granted(&mut table, "b", case), None, "the build is next");
    granted(&mut table, "b", Ask::CaseEnded { bytes: CASE });
    let started = granted(&mut table, "a", build);
    assert_eq!(started, Some(3), "9 GiB hold three beside two cases");
    assert_eq!(granted(&mut table, "b", case), None, "nothing is left");
}

/// The build waits for a suite, not for the cases, so what is left is theirs meanwhile.
#[test]
fn cases_go_on_while_suites_leave_no_room_for_a_build() {
    let mut table = Table::new(gate(8 << 30), JOB, CASE);
    let suite = Ask::Suite {
        processes: 13,
        each: 512 * MIB,
    };
    assert_eq!(granted(&mut table, "s", suite), Some(6656 * MIB));
    let build = build(0, 8);
    assert_eq!(granted(&mut table, "a", build), None);
    let case = Ask::Case { each: CASE };
    assert_eq!(granted(&mut table, "b", case), Some(CASE));
    granted(&mut table, "s", Ask::Gone);
    assert_eq!(
        granted(&mut table, "b", case),
        None,
        "now the build is next"
    );
}

/// A plain run has memory for each thread, however little that is.
#[test]
fn a_plain_run_charges_a_case_its_threads_part_at_most() {
    let plain = Allowance {
        memory: 4 << 30,
        most: Some(512 * MIB),
    };
    assert_eq!((plain.width(8, CASE), gate(4 << 30).width(8, CASE)), (8, 2));
    let mut table = Table::new(plain, JOB, CASE);
    let case = Ask::Case { each: CASE };
    for _ in 0..8 {
        assert_eq!(granted(&mut table, "a", case), Some(512 * MIB));
    }
    assert_eq!(granted(&mut table, "a", case), None);
}

#[test]
fn too_little_memory_and_memory_nobody_held_are_errors() {
    let tight = Table::new(gate(CASE - 1), JOB, CASE);
    let build = build(0, 1);
    let why = |ask| tight.next("a", ask).expect_err("refused");
    assert!(why(build).contains("cannot fund one compiler job"));
    assert!(why(Ask::Case { each: CASE }).contains("cannot fund a launch"));
    assert!(why(Ask::CaseEnded { bytes: 1 }).contains("nothing held"));
}

/// Each build waits at a place of its own, also while another holds the turn, and one of no width
/// still builds with a job.
#[test]
fn a_place_belongs_to_one_build_and_a_build_has_a_job() {
    let mut table = Table::new(gate(16 << 30), JOB, CASE);
    assert_eq!(granted(&mut table, "a", build(0, 0)), Some(1));
    assert_eq!(granted(&mut table, "b", build(1, 4)), None);
    let twice = table.next("c", build(1, 4));
    assert!(
        twice
            .expect_err("refused")
            .contains("two builds wait at place 1")
    );
}

/// A run that became narrower holds the builds of workers it started before to its new width. A
/// build that runs keeps its jobs, and a wider run lets the next one be wider again.
#[test]
fn a_build_starts_within_the_width_the_run_has_by_then() {
    let mut table = Table::new(gate(64 * JOB), JOB, CASE);
    assert_eq!(granted(&mut table, "a", build(0, 16)), Some(16));
    table = table.within(6);
    assert_eq!(table.building(), Some(("a", 16)));
    granted(&mut table, "a", Ask::BuildEnded);
    assert_eq!(table.building(), None);
    assert_eq!(granted(&mut table, "b", build(1, 16)), Some(6));
    granted(&mut table, "b", Ask::BuildEnded);
    table = table.within(12);
    assert_eq!(granted(&mut table, "c", build(2, 16)), Some(12));
}
