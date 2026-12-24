//! Which passes a mark ends, and which it leaves.

use super::*;

/// The pass stands between two marks of one run, and the marks of another run between them ended it.
#[test]
fn no_later_mark_brings_back_a_pass_that_an_earlier_one_ended() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let stands = |key: &VerdictKey| v.passes("a look").stands(keys(key, &failed));
    let fail = |run: &str| v.passes(run).fail(&failed);
    let start = |run: &str| v.passes(run).start([], &failed, Within::Checkout);
    for mark in [&fail as &dyn Fn(&str), &start] {
        mark("a");
        let stored = v.look(&failed);
        assert!(stands(&stored));
        v.store(&v.attempt(&stored), keys(&stored, &failed), "b")
            .unwrap();
        assert!(matches!(v.lookup(&v.look(&failed), 0), Lookup::Hit(_)));
        for id in ["c", "a"] {
            mark(id);
            let found = v.lookup(&v.look(&failed), 0);
            assert!(matches!(found, Lookup::Miss(_)), "{id}");
            assert!(!stands(&stored), "{id}");
        }
    }
}

/// A run keeps the pass of its own start alone, and not when the target failed since its look.
#[test]
fn a_start_moves_the_key_of_its_own_run_and_forgets_no_failure() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let same = |key: &VerdictKey| v.passes("a look").stands(keys(key, &failed));
    v.passes("red").fail(&failed);
    let mut key = v.look(&failed);
    for run in ["one", "two"] {
        v.passes(run).start([&mut key], &failed, Within::Checkout);
        assert!(same(&key), "{run}: {}", key.selector);
    }
    let elsewhere = v.root.join("another checkout");
    let three = v.fixture.store.passes(&elsewhere, "three");
    three.start([], &failed, Within::Checkout);
    assert!(same(&key), "a start in another checkout");
    v.passes("red again").fail(&failed);
    let four = v.passes("four");
    four.start([&mut key], &failed, Within::Checkout);
    assert!(!same(&key), "a failure from before the start");
}

/// Nobody knows which files the failure was over, so it reaches the pass of a run under way too. It
/// does not say that the target's files move.
#[test]
fn an_end_of_all_passes_reaches_a_pass_that_is_stored_after_it() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let stands = |key: &VerdictKey| v.passes("a look").stands(keys(key, &failed));
    let keep = |key: &VerdictKey| v.store(&v.attempt(key), keys(key, &failed), "a");
    let under_way = v.look(&failed);
    keep(&under_way).unwrap();
    store.take_back("t", Why::Red("red")).unwrap();
    assert!(!store.files_move("t"));
    assert!(!stands(&under_way));
    v.store_late(&under_way, "a");
    let key = v.look(&failed);
    assert!(matches!(v.lookup(&key, 0), Lookup::Miss(_)));
    keep(&key).unwrap();
    assert!(matches!(v.lookup(&v.look(&failed), 0), Lookup::Hit(_)));
    // The marks of a later failure and start stand behind it, and each keeps it.
    v.passes("red").fail(&failed);
    let mut later = v.look(&failed);
    assert!(!later.marks_stand_in(&key));
    assert!(key.marks_stand_in(&later));
    let start = v.passes("start");
    start.start([&mut later], &failed, Within::Project);
    assert!(stands(&later));
}

/// Two targets of a run have one part, each in a worker of its own, and an older pass matched for
/// both. The second worker starts the part after it was red in the first.
#[test]
fn a_start_keeps_the_failure_of_its_own_run() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let mut second = v.look(&failed);
    let run = v.passes("run");
    run.start([], &failed, Within::Project);
    run.fail(&failed);
    run.start([&mut second], &failed, Within::Project);
    assert!(run.failed_here(&failed));
    assert!(!run.stands(keys(&second, &failed)));
    // The next run starts it anew, and its pass counts.
    let next = v.passes("next");
    next.start([&mut second], &failed, Within::Project);
    assert!(!next.failed_here(&failed));
    assert!(next.stands(keys(&second, &failed)));
}

/// The pass that was there at the look rests on a file beside the key that moved. One whose file is
/// back when the failure ends, or that came after the look, is over the files that the failure was
/// over, and one that another failure or start ended meanwhile does not come back.
#[test]
fn a_failure_keeps_the_pass_of_a_moved_file_and_brings_no_ended_one_back() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let pass = || {
        let key = v.look(&failed);
        v.store(&v.attempt(&key), keys(&key, &failed), "a").unwrap();
        (v.look_up(&key, 0).saved().expect("a pass"), key)
    };
    let fail = |key: &VerdictKey, looked| {
        let red = v.passes("red");
        red.fail_beside(&failed, std::slice::from_ref(key), looked);
        assert!(!red.stands(keys(key, &failed)));
    };
    let beside = v.root.join(v.report.key().0);
    let text = fs::read(&beside).unwrap();
    let away = || fs::write(&beside, "another text").unwrap();
    let back = || fs::write(&beside, &text).unwrap();
    let tick = Duration::from_nanos(1);
    let hits = || matches!(v.lookup(&v.look(&failed), 0), Lookup::Hit(_));
    let (saved, _) = pass();
    for round in ["once", "twice"] {
        away();
        fail(&v.look(&failed), saved + tick);
        back();
        assert!(hits(), "{round}");
    }
    fail(&v.look(&failed), saved + tick);
    assert!(!hits(), "the file was back");
    let (saved, key) = pass();
    away();
    fail(&key, saved);
    back();
    assert!(!hits(), "stored later");
    let another = v.passes("another");
    let again = || another.fail(&failed);
    let start = || another.start([], &failed, Within::Checkout);
    let all = || assert!(store.take_back("t", Why::Red("another")).is_ok());
    for meanwhile in [&again as &dyn Fn(), &start, &all] {
        let (saved, key) = pass();
        meanwhile();
        away();
        fail(&key, saved + tick);
        back();
        assert!(!hits(), "ended");
    }
}
