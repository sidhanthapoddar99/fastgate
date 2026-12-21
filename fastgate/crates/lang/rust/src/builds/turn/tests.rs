use super::*;

const GIB: u64 = 1 << 30;

fn turns(memory: Option<u64>) -> (tempfile::TempDir, Turns) {
    let dir = tempfile::tempdir().expect("a run folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let turns = Turns::open(&run, memory).expect("made");
    (dir, turns)
}

#[test]
fn one_build_has_the_turn_and_the_first_started_target_in_line_goes_next() {
    let (_dir, turns) = turns(None);
    let (second, first) = (turns.wait(2).unwrap(), turns.wait(1).unwrap());
    assert!(
        second.take("b").unwrap().is_none(),
        "the first in line goes first"
    );
    let turn = first.take("a").unwrap().expect("the turn is free");
    drop(first);
    assert!(second.take("b").unwrap().is_none(), "a builds");
    turn.end();
    assert!(second.take("b").unwrap().is_some());
}

/// A worker that died frees its lock, but its compilers may still run.
#[test]
fn a_build_whose_worker_died_keeps_the_next_one_out_until_its_processes_are_gone() {
    let (_dir, turns) = turns(Some(16 * GIB));
    drop(turns.take("a").unwrap().expect("the turn is free"));
    assert!(turns.take("b").unwrap().is_none());
    assert!(turns.one(false).unwrap().is_none(), "nor does a case start");
    turns.ended("other", true).unwrap();
    assert!(turns.take("b").unwrap().is_none(), "another target ended");
    turns.ended("a", true).unwrap();
    assert!(turns.one(false).unwrap().is_some());
    drop(turns.take("b").unwrap().expect("a's processes are gone"));
    turns.ended("b", false).unwrap();
    assert!(turns.take("c").is_err(), "b's processes may run for ever");
    assert!(turns.one(false).is_err());
}

#[test]
fn a_build_waits_for_the_cases_and_lets_no_new_one_start() {
    let (_dir, turns) = turns(Some(9 * GIB));
    let cases = [turns.one(false).unwrap(), turns.one(false).unwrap()];
    assert!(cases.iter().all(Option::is_some));
    let mut build = turns.collect();
    assert_eq!(
        build.ready(8).unwrap(),
        None,
        "the cases hold what it needs"
    );
    assert!(turns.one(false).unwrap().is_none(), "no case takes it away");
    drop(cases);
    assert_eq!(build.ready(8).unwrap(), Some(4), "9 GiB fund four jobs");
    let held = build.done();
    assert!(turns.one(false).unwrap().is_none(), "1 GiB is left");
    drop(held);
    assert!(turns.one(false).unwrap().is_some());
}

#[test]
fn a_build_takes_the_jobs_that_fit_beside_the_suites() {
    let (_dir, turns) = turns(Some(16 * GIB));
    let suite = turns.suite(6 * GIB).unwrap().expect("6 GiB are free");
    turns.suites([&suite].into_iter()).unwrap();
    let mut build = turns.collect();
    assert_eq!(build.ready(8).unwrap(), Some(5));
    drop(build);
    let all = turns.suite(100 * GIB).unwrap();
    assert!(all.is_none(), "a suite that wants everything waits");
    drop(suite);
    let all = turns
        .suite(100 * GIB)
        .unwrap()
        .expect("and gets all there is");
    turns.suites([&all].into_iter()).unwrap();
    let mut build = turns.collect();
    assert_eq!(build.ready(8).unwrap(), None, "a build waits for the suite");
}

/// The build waits for a suite, not for the cases, so what is left is theirs meanwhile.
#[test]
fn cases_go_on_while_suites_leave_no_room_for_a_build() {
    let (_dir, turns) = turns(Some(8 * GIB));
    let suite = turns
        .suite(13 * GIB / 2)
        .unwrap()
        .expect("6.5 GiB are free");
    turns.suites([&suite].into_iter()).unwrap();
    let mut build = turns.collect();
    assert_eq!(build.ready(8).unwrap(), None);
    let case = turns.one(false).unwrap().expect("1.5 GiB are left");
    drop(suite);
    turns.suites(std::iter::empty()).unwrap();
    assert_eq!(
        build.ready(8).unwrap(),
        None,
        "the case holds what it needs"
    );
    assert!(turns.one(false).unwrap().is_none(), "now no case starts");
    drop(case);
    assert_eq!(build.ready(8).unwrap(), Some(4));
}

#[test]
fn memory_for_less_than_one_job_is_an_error_and_no_limit_needs_none() {
    let (_dir, tight) = turns(Some(JOB_BYTES - 1));
    let mut build = tight.collect();
    assert!(
        build
            .ready(8)
            .unwrap_err()
            .contains("cannot fund one compiler job")
    );
    let (_dir, free) = turns(None);
    let _all: Vec<_> = (0..50).map(|_| free.one(true).unwrap().unwrap()).collect();
    assert_eq!(free.collect().ready(8).unwrap(), Some(8));
}
