//! Which passes a mark ends, and which it leaves.

use super::*;

/// The pass stands between two marks of one run, and the marks of another run between them ended it.
#[test]
fn no_later_mark_brings_back_a_pass_that_an_earlier_one_ended() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let stands = |key: &VerdictKey| v.passes("a look").stands(keys(key, &failed));
    let fail = |run: &str| v.passes(run).fail(&failed, None).unwrap();
    let start = |run: &str| v.passes(run).start([], &failed, Within::Checkout).unwrap();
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
    v.passes("red").fail(&failed, None).unwrap();
    let mut key = v.look(&failed);
    for run in ["one", "two"] {
        v.passes(run)
            .start([&mut key], &failed, Within::Checkout)
            .unwrap();
        assert!(same(&key), "{run}: {}", key.selector);
    }
    let elsewhere = v.root.join("another checkout");
    let three = v.fixture.store.passes(&elsewhere, "three");
    three.start([], &failed, Within::Checkout).unwrap();
    assert!(same(&key), "a start in another checkout");
    v.passes("red again").fail(&failed, None).unwrap();
    let four = v.passes("four");
    four.start([&mut key], &failed, Within::Checkout).unwrap();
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
    store.end_all("t", "red").unwrap();
    assert!(!store.files_move("t"));
    assert!(!stands(&under_way));
    v.store_late(&under_way, "a");
    let key = v.look(&failed);
    assert!(matches!(v.lookup(&key, 0), Lookup::Miss(_)));
    keep(&key).unwrap();
    assert!(matches!(v.lookup(&v.look(&failed), 0), Lookup::Hit(_)));
    // The marks of a later failure and start stand behind it, and each keeps it.
    v.passes("red").fail(&failed, None).unwrap();
    let mut later = v.look(&failed);
    assert!(!later.marks_stand_in(&key));
    assert!(key.marks_stand_in(&later));
    let start = v.passes("start");
    start.start([&mut later], &failed, Within::Project).unwrap();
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
    run.start([], &failed, Within::Project).unwrap();
    run.fail(&failed, None).unwrap();
    run.start([&mut second], &failed, Within::Project).unwrap();
    assert!(run.failed_here(&failed));
    assert!(!run.stands(keys(&second, &failed)));
    // The next run starts it anew, and its pass counts.
    let next = v.passes("next");
    next.start([&mut second], &failed, Within::Project).unwrap();
    assert!(!next.failed_here(&failed));
    assert!(next.stands(keys(&second, &failed)));
}

/// Another run is red while the writer waits for the store, so its red end comes after the look and
/// before the pass would lie there. The same for a run that takes a pass it found.
#[test]
fn a_red_end_while_a_run_waits_for_the_store_reaches_it() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let ended = |red: &str, ask: &(dyn Fn(&Attempt, PassKeys<'_>) -> bool + Sync)| {
        let key = v.look(&failed);
        v.store(&v.attempt(&key), keys(&key, &failed), "before")
            .unwrap();
        let attempt = v.attempt(&key);
        std::thread::scope(|scope| {
            let held = with_ordinary(&v.fixture.store.disabled("t"), LockMode::Exclusive, |_| {
                let asks = scope.spawn(|| ask(&attempt, keys(&key, &failed)));
                std::thread::sleep(Duration::from_millis(300));
                assert!(!asks.is_finished(), "it waits for nobody");
                v.red_by_hand(&failed, red);
                asks
            });
            held.unwrap().join().unwrap()
        })
    };
    let stores = |attempt: &Attempt, keys: PassKeys<'_>| {
        let stored = v.store(attempt, keys, "late");
        stored == Err(NotStored::Ended)
    };
    assert!(ended("one", &stores), "stored");
    let accepts = |attempt: &Attempt, keys: PassKeys<'_>| {
        let passes = v.passes("a look");
        let taken = passes.accept(attempt, keys, Within::Project, &Stamps::default());
        taken == Err("a failure ended the pass during lookup".into())
    };
    assert!(ended("another", &accepts), "accepted");
}

/// A mark that ends a pass and the storing of one cannot happen at once, so the store has either
/// the pass and then its end, or the end and no pass.
#[test]
fn a_mark_waits_for_a_run_that_stores_a_pass() {
    let v = Verdict::new();
    let failed = v.key(&v.inputs(&["input"], "same"));
    let fail = || v.passes("red").fail(&failed, None).unwrap();
    let start = || {
        v.passes("a start")
            .start([], &failed, Within::Checkout)
            .unwrap()
    };
    let all = || v.fixture.store.end_all("t", "red").unwrap();
    let ends: [&(dyn Fn() + Sync); 3] = [&fail, &start, &all];
    for end in ends {
        std::thread::scope(|scope| {
            let held = with_ordinary(&v.fixture.store.disabled("t"), LockMode::Shared, |_| {
                let ends = scope.spawn(end);
                std::thread::sleep(Duration::from_millis(100));
                assert!(!ends.is_finished(), "it waits for nobody");
                ends
            });
            held.unwrap().join().unwrap();
        });
    }
}
