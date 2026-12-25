use super::*;
use fastgate_base::fs::claimed::Claimed;

const GIB: u64 = 1 << 30;

fn suite(place: u32, processes: u32, each: u64) -> Suite {
    Suite {
        place,
        slots: processes,
        processes,
        each,
        passes: false,
    }
}

fn opened(memory: u64) -> (tempfile::TempDir, Suites, Turns) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
    let place = Place {
        run: &run,
        memory: None,
    };
    let allowance = Allowance { memory, most: None };
    let mut suites = Suites::default();
    suites.open(place, allowance, 8).expect("the run's table");
    let worker = turn::open(place, allowance, 8).expect("a worker's view of it");
    (dir, suites, worker)
}

#[test]
fn a_controller_counts_once_beside_its_workers() {
    for (threads, fixed, controller, processes) in [
        (1, None, false, 1),
        (4, None, false, 4),
        (1, None, true, 2),
        (4, None, true, 5),
        (3, Some(4), true, 4),
        (1, Some(3), false, 3),
    ] {
        let counted = super::processes(threads, fixed, controller);
        assert_eq!(counted, processes, "{threads} {fixed:?} {controller}");
    }
}

#[test]
fn a_suite_holds_its_memory_until_its_processes_are_gone() {
    let (_dir, mut suites, _) = opened(4 * GIB);
    assert_eq!(suites.begin("a", suite(1, 3, GIB)), Ok(Ok(3)));
    assert_eq!(suites.begin("b", suite(2, 2, GIB)), Ok(Err(Lack::Memory)));
    assert_eq!(
        suites.begin("unsized", suite(3, 2, 0)),
        Ok(Err(Lack::Memory)),
        "b first"
    );
    suites.end("a", None).expect("it ended");
    assert_eq!(suites.begin("b", suite(2, 2, GIB)), Ok(Ok(2)));
    assert_eq!(suites.begin("unsized", suite(3, 2, 0)), Ok(Ok(2)));
}

#[test]
fn a_suite_that_waits_lacks_threads_unless_only_its_memory_is_taken() {
    let (_dir, mut suites, _) = opened(4 * GIB);
    assert_eq!(suites.begin("holder", suite(1, 7, 0)), Ok(Ok(7)));
    let begun = suites.begin("a", suite(2, 2, 4 * GIB));
    assert_eq!(begun, Ok(Err(Lack::Threads)));
    assert_eq!(suites.begin("b", suite(3, 1, GIB)), begun, "a first");
    suites.end("holder", None).expect("it ended");
    let begun = suites.begin("b", suite(3, 1, GIB));
    assert_eq!(begun, Ok(Err(Lack::Threads)), "its turn");
    assert_eq!(suites.begin("a", suite(2, 2, 4 * GIB)), Ok(Ok(2)));
    let begun = suites.begin("b", suite(3, 1, GIB));
    assert_eq!(begun, Ok(Err(Lack::Memory)));
}

/// A suite keeps its name while it waits, and one that may not start now keeps no room.
#[test]
fn a_suite_waits_under_one_name_until_it_leaves() {
    let (_dir, mut suites, _) = opened(4 * GIB);
    let (first, second) = (JobId::Target("a".into()), JobId::Target("b".into()));
    assert_eq!(suites.begin("holder", suite(1, 3, GIB)), Ok(Ok(3)));
    assert_eq!(suites.start(&first, suite(2, 2, GIB)), Ok(None));
    let name = suites.line[&first].clone();
    assert_eq!(suites.start(&first, suite(2, 2, GIB)), Ok(None));
    assert_eq!(suites.line[&first], name);
    assert_eq!(suites.start(&second, suite(3, 1, GIB)), Ok(None), "a first");
    assert_eq!(suites.lacks(&first), Some(Lack::Memory));
    assert_eq!(suites.lacks(&second), Some(Lack::Memory), "as the first");
    suites.leave(|id| *id == second).expect("written");
    let started = suites.start(&second, suite(3, 1, GIB)).expect("an answer");
    assert!(started.is_some(), "nobody waits before it");
    assert!(suites.line.is_empty());
}

/// What a worker holds goes back only once its processes are shown gone, and one that was not
/// shown gone keeps it for good.
#[test]
fn a_worker_holds_its_slots_until_it_is_shown_gone() {
    let (_dir, mut suites, _) = opened(4 * GIB);
    assert_eq!(suites.begin("recipes", suite(1, 4, 0)), Ok(Ok(4)));
    assert_eq!(suites.begin("suite", suite(2, 2, 0)), Ok(Ok(2)));
    assert_eq!(
        suites.begin("waits", suite(3, 3, 0)),
        Ok(Err(Lack::Threads))
    );
    suites.starts("rust", 4).expect("written");
    assert_eq!((suites.slots("suite"), suites.slots("rust")), (2, 0));
    assert_eq!((suites.slots("waits"), suites.held()), (0, 6));
    suites.end("recipes", None).expect("it ended");
    assert_eq!(suites.held(), 2);
    assert!(!suites.unproved());
    suites.end("suite", Some("no proof")).expect("it is noted");
    assert_eq!(suites.held(), 2);
    assert!(suites.unproved());
}

/// The worker of a split suite changes its own row, and the coordinator hears of it at a look.
#[test]
fn a_look_shows_what_a_suite_gave_back_or_could_use() {
    let (_dir, mut suites, worker) = opened(4 * GIB);
    assert_eq!(suites.begin("split", suite(1, 4, GIB)), Ok(Ok(4)));
    suites.look().expect("read");
    assert_eq!((suites.held(), suites.moves()), (4, 0));
    assert_eq!(worker.processes("split", (3, GIB)), Ok(3));
    suites.look().expect("read");
    assert_eq!((suites.held(), suites.moves()), (3, 1));
    assert_eq!(suites.begin("other", suite(2, 1, GIB)), Ok(Ok(1)));
    assert_eq!(worker.processes("split", (4, GIB)), Ok(3));
    suites.look().expect("read");
    assert!(suites.wishes() && suites.moves() == 2);
    suites.end("other", None).expect("it ended");
    assert_eq!(worker.processes("split", (4, GIB)), Ok(4));
    suites.look().expect("read");
    assert_eq!((suites.slots("split"), suites.wishes()), (4, false));
    suites.end("split", None).expect("it ended");
    suites.look().expect("nothing to read");
    assert_eq!((suites.held(), suites.moves()), (0, 3));
}

/// Nobody would ever free the lost memory, so whoever waits for it stops with the reason.
#[test]
fn after_a_target_that_is_not_shown_gone_nothing_of_the_run_starts() {
    let (_dir, mut suites, worker) = opened(4 * GIB);
    assert_eq!(suites.begin("a", suite(1, 1, GIB)), Ok(Ok(1)));
    suites.end("a", Some("no proof")).expect("it is noted");
    assert_eq!(suites.begin("b", suite(2, 1, GIB)), Ok(Err(Lack::Memory)));
    assert_eq!(
        suites.begin("unsized", suite(3, 1, 0)),
        Ok(Err(Lack::Memory))
    );
    let why = worker
        .suite("c", suite(4, 1, GIB))
        .expect_err("another worker stops");
    assert!(why.contains("no proof"), "{why}");
}

/// A worker that keeps memory it could not show free writes so into the table, and the
/// coordinator then starts no target, a Rust one included, before it hears from that worker.
#[test]
fn a_refusal_a_worker_wrote_closes_the_run() {
    let (_dir, mut suites, worker) = opened(4 * GIB);
    assert_eq!(suites.closed(), Ok(false));
    worker
        .settle("a", Some("the memory of `a` stays charged"))
        .expect("written");
    assert_eq!(suites.closed(), Ok(true));
    assert_eq!(suites.refusal(), Some("the memory of `a` stays charged"));
    assert_eq!(
        suites.begin("unsized", suite(3, 1, 0)),
        Ok(Err(Lack::Memory))
    );
}
