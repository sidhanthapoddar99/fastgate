use super::*;

const GIB: u64 = 1 << 30;

fn turns(memory: u64) -> (tempfile::TempDir, Folder, Turns) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let turns = Turns::open(&run, Allowance { memory, most: None }).expect("made");
    (dir, run, turns)
}

/// Whether a launch of 3 GiB, more than a build leaves beside it, must wait.
fn full(turns: &Turns) -> bool {
    turns.launch("other", 3 * GIB).expect("an answer").is_none()
}

#[test]
fn a_grant_goes_back_when_it_is_dropped_and_stays_when_it_is_kept() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let build = turns.line("a", 0).ready(8).unwrap().expect("all is free");
    assert_eq!(build.jobs(), Some(1), "it leaves room for one case");
    assert!(full(&turns));
    drop(build);
    assert!(!full(&turns));
    turns
        .line("a", 0)
        .ready(8)
        .unwrap()
        .expect("free again")
        .keep();
    assert!(full(&turns), "its processes may still run");
    turns.settle("a", None).unwrap();
    assert!(!full(&turns));
}

#[test]
fn a_build_that_gives_up_leaves_the_line_and_the_turn() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let case = turns.launch("b", 3 * GIB).unwrap().expect("free");
    let mut first = turns.line("a", 0);
    assert!(first.ready(8).unwrap().is_none(), "it waits for the case");
    let mut second = turns.line("c", 1);
    assert!(second.ready(1).unwrap().is_none(), "a has the turn");
    drop(first);
    drop(case);
    assert!(second.ready(1).unwrap().is_some(), "the turn went on to c");
}

/// A second process of the run opens the same table, and a loss ends it for both.
#[test]
fn a_loss_is_final_for_everyone() {
    let (_dir, run, turns) = turns(4 * GIB);
    let unlike = Allowance {
        memory: 0,
        most: None,
    };
    let other = Turns::open(&run, unlike).expect("the same table");
    assert!(!full(&other));
    turns
        .settle("a", Some("its processes may still run"))
        .unwrap();
    turns.settle("a", None).unwrap();
    let refused = other.launch("b", GIB).expect_err("nothing starts");
    assert_eq!(refused, "its processes may still run");
}

#[test]
fn a_table_that_cannot_be_trusted_is_an_error() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let text = |turns: &Turns| turns.folder.read(TABLE).unwrap().expect("a table");
    let good = String::from_utf8(text(&turns)).expect("text");
    for bad in ["", "{", &good.replacen("\"version\":1", "\"version\":2", 1)] {
        turns.folder.replace(TABLE, bad.as_bytes()).unwrap();
        assert!(turns.launch("a", GIB).is_err(), "{bad}");
        assert!(turns.line("a", 0).ready(1).is_err(), "{bad}");
    }
    turns.folder.remove(TABLE).unwrap();
    assert!(turns.launch("a", GIB).is_err());
}

/// Threads of two workers take and give back at once, and never more than there is.
#[test]
fn many_at_once_never_hold_more_than_the_memory() {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    let (_dir, _run, turns) = turns(4 * GIB);
    let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (turns, now, most) = (&turns, &now, &most);
            scope.spawn(move || {
                let member = if n % 2 == 0 { "a" } else { "b" };
                for _ in 0..25 {
                    let grant = loop {
                        if let Some(grant) = turns.launch(member, GIB).unwrap() {
                            break grant;
                        }
                        std::thread::yield_now();
                    };
                    most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                    now.fetch_sub(1, SeqCst);
                    drop(grant);
                }
            });
        }
    });
    assert!(most.load(SeqCst) <= 4);
    assert!(turns.launch("c", 4 * GIB).unwrap().is_some(), "all is back");
}

#[cfg(debug_assertions)]
#[test]
fn whoever_holds_a_grant_may_not_wait() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let panics = || std::panic::catch_unwind(|| turns.waits("a slot")).is_err();
    let case = turns.launch("a", GIB).unwrap().expect("free");
    let build = turns.line("a", 0).ready(1).unwrap().expect("free");
    assert!(panics());
    drop(case);
    assert!(panics(), "it still holds the build");
    std::thread::scope(|scope| {
        let other = scope.spawn(|| turns.waits("a slot"));
        assert_eq!(other.join().expect("no panic"), Ok(()));
    });
    drop(build);
    assert!(!panics());
}

/// It would wait for what its own processes hold.
#[test]
fn a_worker_that_kept_a_grant_waits_for_nothing_more() {
    let (_dir, _run, first) = turns(4 * GIB);
    let (_dir, _run, other) = turns(4 * GIB);
    first.line("a", 0).ready(1).unwrap().expect("free").keep();
    let why = first.waits("a slot").expect_err("it ends");
    assert!(why.contains("could not be shown to have ended"), "{why}");
    assert_eq!(other.waits("a slot"), Ok(()), "another run goes on");
}
