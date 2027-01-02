use super::line::GIVES_WAY;
use super::store::TABLE;
use super::*;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_schedule::run_table::{Takes, VERSION};
use std::io;
use std::path::Path;
use std::time::Instant;

#[cfg(all(test, unix))]
pub(crate) mod denied;

const GIB: u64 = 1 << 30;
const ANY: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};

/// Its builds keep the jobs they start with.
#[derive(Debug)]
struct Fixed;

impl Feed for Fixed {
    fn make(&self, _folder: &Path, _tokens: u32, _turns: &Turns) -> io::Result<Pipe> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn add(&self, _folder: &Path, _tokens: u32) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn take(&self, _folder: &Path, _tokens: u32) -> io::Result<u32> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn remove(&self, _folder: &Path) {}
}

/// A build that leaves room for a case of 1.5 GiB.
fn in_line<'t>(turns: &'t Turns, member: &'t str, place: u32) -> Line<'t> {
    let sizes = Sizes {
        job: |_, _| 2 * GIB,
        beside: 3 * GIB / 2,
    };
    turns.line((member, place), sizes)
}

/// A run with `memory`, whose table lies in memory: the test's folder stands for that.
pub(crate) fn turns(memory: u64) -> (tempfile::TempDir, Folder, Turns) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let place = Place {
        run: &run,
        memory: Some(dir.path()),
    };
    let turns = Turns::open(place, (Allowance { memory, most: None }, 8), &Fixed).expect("made");
    (dir, run, turns)
}

/// The place of the table of `run` for another process of it.
fn joins(run: &Folder) -> Place<'_> {
    Place { run, memory: None }
}

/// Whether a launch of 3 GiB, more than a build leaves beside it, must wait.
fn full(turns: &Turns) -> bool {
    let grant = turns
        .launch(("other", 3), ANY, (3 * GIB, None))
        .expect("an answer");
    let full = grant.is_none();
    grant
        .into_iter()
        .for_each(|grant| grant.end().expect("given back"));
    full
}

#[test]
fn a_grant_goes_back_by_its_end_and_a_kept_one_stops_the_run() {
    let (_dir, run, turns) = turns(4 * GIB);
    let build = in_line(&turns, "a", 0)
        .ready(8, 0)
        .unwrap()
        .expect("all is free");
    assert_eq!(build.jobs(), Some(1), "it leaves room for one case");
    assert!(full(&turns));
    build.end().unwrap();
    assert!(!full(&turns));
    let build = in_line(&turns, "a", 0)
        .ready(8, 0)
        .unwrap()
        .expect("free again");
    let why = build.keep("its call's processes could not be shown gone");
    assert_eq!(
        why,
        "the memory of `a` stays charged: its call's processes could not be shown gone"
    );
    let unlike = Allowance {
        memory: 0,
        most: None,
    };
    let other = Turns::open(joins(&run), (unlike, 1), &Fixed).expect("another worker's view");
    let refused = other
        .launch(("b", 1), ANY, (GIB, None))
        .expect_err("nothing of the run starts");
    assert_eq!(refused, why, "the table says whose memory and why");
}

/// The build of a run's only target gets every job that the memory pays for, because no case can
/// start beside it.
#[test]
fn a_build_that_is_alone_leaves_no_room_for_a_case() {
    let (_dir, _run, turns) = turns(4 * GIB);
    for (alone, jobs) in [(false, 1), (true, 2)] {
        let mut line = in_line(&turns, "a", 0).alone(alone);
        let build = line.ready(8, 0).unwrap().expect("all is free");
        assert_eq!(build.jobs(), Some(jobs), "alone: {alone}");
        build.end().unwrap();
    }
}

/// Waits until the clock that times a look has moved: Windows moves it every 10 to 16 ms only.
fn a_tick() {
    let start = crate::clock::boot_ms();
    while crate::clock::boot_ms() == start {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A look at the cores helps the workers of the run, which are other processes, for its time only.
#[test]
fn a_look_at_idle_cores_counts_for_its_time() {
    let (_dir, run, turns) = turns(16 * GIB);
    turns.width(Some(1)).unwrap();
    let launch = || turns.launch(("a", 0), ANY, (GIB, None)).unwrap();
    let first = launch().expect("free");
    let idle = Busy {
        run: 0,
        machine: 0,
        usual: 1,
    };
    let allowance = Allowance {
        memory: 16 * GIB,
        most: None,
    };
    let coordinator = Turns::open(joins(&run), (allowance, 8), &Fixed).expect("the same table");
    let minute = Duration::from_secs(60);
    for (busy, lasts, starts) in [
        (Some(idle), Duration::ZERO, false),
        (None, minute, false),
        (Some(idle), minute, true),
    ] {
        assert!(launch().is_none(), "it waits");
        coordinator.look(Some(idle), Some(lasts)).unwrap();
        coordinator.look(busy, Some(lasts)).unwrap();
        a_tick();
        let more = launch();
        assert_eq!(more.is_some(), starts, "{busy:?} {lasts:?}");
        more.into_iter().for_each(|grant| grant.end().unwrap());
    }
    first.end().unwrap();
}

/// A grant that a path drops gave no proof that its processes are gone.
#[test]
fn a_dropped_grant_stops_the_run() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let case = turns
        .launch(("a", 0), ANY, (GIB, None))
        .unwrap()
        .expect("free");
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(case)));
    assert_eq!(
        dropped.is_err(),
        cfg!(debug_assertions),
        "a debug build stops there"
    );
    let why = turns
        .launch(("b", 1), ANY, (GIB, None))
        .expect_err("nothing starts");
    assert!(why.contains("dropped without proof"), "{why}");
}

/// A case that already waits for memory when another holder's processes cannot be shown gone ends
/// at its next look, not at its time limit.
#[test]
fn a_wait_under_way_ends_when_a_grant_is_kept() {
    let (_dir, _run, turns) = turns(3 * GIB);
    let build = in_line(&turns, "a", 0).ready(1, 0).unwrap().expect("free");
    let (asked, ask) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            let mut first = true;
            loop {
                turns.waits("memory")?;
                if turns.launch(("b", 1), ANY, (2 * GIB, None))?.is_some() {
                    return Ok(());
                }
                if std::mem::take(&mut first) {
                    asked.send(()).expect("the test listens");
                }
                std::thread::yield_now();
            }
        });
        ask.recv().expect("it waits");
        let why = build.keep("a doctest call could not be shown gone");
        let ended: Result<(), String> = waiter.join().expect("no panic");
        assert_eq!(ended, Err(why));
    });
}

#[test]
fn a_build_that_gives_up_leaves_the_line_and_the_turn() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let case = turns
        .launch(("b", 1), ANY, (3 * GIB, None))
        .unwrap()
        .expect("free");
    let mut first = in_line(&turns, "a", 0);
    assert!(
        first.ready(8, 0).unwrap().is_none(),
        "it waits for the case"
    );
    let mut second = in_line(&turns, "c", 1);
    assert!(second.ready(1, 0).unwrap().is_none(), "a has the turn");
    drop(first);
    case.end().unwrap();
    assert!(
        second.ready(1, 0).unwrap().expect("its turn").end().is_ok(),
        "the turn went on to c"
    );
}

/// A second process of the run opens the same table, and a loss ends it for both.
#[test]
fn a_loss_is_final_for_everyone() {
    let (_dir, run, turns) = turns(4 * GIB);
    let unlike = Allowance {
        memory: 0,
        most: None,
    };
    let other = Turns::open(joins(&run), (unlike, 1), &Fixed).expect("the same table");
    assert!(!full(&other));
    turns
        .settle("a", Some("its processes may still run"))
        .unwrap();
    turns.settle("a", None).unwrap();
    let refused = other
        .launch(("b", 1), ANY, (GIB, None))
        .expect_err("nothing starts");
    assert_eq!(refused, "its processes may still run");
}

#[test]
fn a_table_that_cannot_be_trusted_is_an_error() {
    let (dir, _run, turns) = turns(4 * GIB);
    let good = turns.store.lock().unwrap().read().unwrap();
    let good = String::from_utf8(good.expect("a table")).expect("text");
    let version = |of: u32| format!("\"version\":{of}");
    let newer = good.replacen(&version(VERSION), &version(VERSION + 1), 1);
    for bad in ["", "{", &newer] {
        turns.store.lock().unwrap().write(bad.as_bytes()).unwrap();
        assert!(turns.launch(("a", 0), ANY, (GIB, None)).is_err(), "{bad}");
        assert!(in_line(&turns, "a", 0).ready(1, 0).is_err(), "{bad}");
    }
    let folder = turns.store.folder.path().file_name().expect("a name");
    std::fs::remove_file(dir.path().join(folder).join(TABLE)).expect("the table");
    assert!(turns.launch(("a", 0), ANY, (GIB, None)).is_err());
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
                        if let Some(grant) =
                            turns.launch((member, n / 2), ANY, (GIB, None)).unwrap()
                        {
                            break grant;
                        }
                        std::thread::yield_now();
                    };
                    most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                    now.fetch_sub(1, SeqCst);
                    grant.end().unwrap();
                }
            });
        }
    });
    assert!(most.load(SeqCst) <= 4);
    let all = turns
        .launch(("c", 2), ANY, (4 * GIB, None))
        .unwrap()
        .expect("all is back");
    all.end().unwrap();
}

#[cfg(debug_assertions)]
#[test]
fn whoever_holds_a_grant_may_not_wait() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let panics = || std::panic::catch_unwind(|| turns.waits("a slot")).is_err();
    let case = turns
        .launch(("a", 0), ANY, (GIB, None))
        .unwrap()
        .expect("free");
    let build = in_line(&turns, "a", 0).ready(1, 0).unwrap().expect("free");
    assert!(panics());
    case.end().unwrap();
    assert!(panics(), "it still holds the build");
    std::thread::scope(|scope| {
        let other = scope.spawn(|| turns.waits("a slot"));
        assert_eq!(other.join().expect("no panic"), Ok(()));
    });
    build.end().unwrap();
    assert!(!panics());
}

/// It would wait for what its own processes hold.
#[test]
fn a_worker_that_kept_a_grant_waits_for_nothing_more() {
    let (_dir, _run, first) = turns(4 * GIB);
    let (_dir, _run, other) = turns(4 * GIB);
    let build = in_line(&first, "a", 0).ready(1, 0).unwrap().expect("free");
    let kept = build.keep("its processes may still run");
    assert_eq!(first.waits("a slot"), Err(kept), "it ends");
    assert_eq!(other.waits("a slot"), Ok(()), "another run goes on");
}

/// A refusal is read without the table's lock, so a stuck writer that holds it delays no look.
#[test]
fn a_refusal_is_read_while_a_writer_holds_the_lock() {
    let (_dir, _run, turns) = turns(4 * GIB);
    assert_eq!(turns.refusal(), Ok(None));
    turns
        .settle("a", Some("its processes were not shown gone"))
        .unwrap();
    let _writer = turns.store.lock().expect("the lock");
    let started = std::time::Instant::now();
    assert_eq!(
        turns.refusal(),
        Ok(Some("its processes were not shown gone".into()))
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

/// A pool's dispatcher asks for a slot and another thread runs the case, so only that one may wait
/// for nothing more.
#[cfg(debug_assertions)]
#[test]
fn a_grant_belongs_to_the_thread_that_uses_it() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let mut case = turns
        .launch(("a", 0), ANY, (GIB, None))
        .unwrap()
        .expect("free");
    case.pass();
    assert_eq!(turns.waits("a slot"), Ok(()), "it handed the grant on");
    std::thread::scope(|scope| {
        let turns = &turns;
        let user = scope.spawn(move || {
            case.taken();
            let refused = std::panic::catch_unwind(|| turns.waits("a slot")).is_err();
            case.end().unwrap();
            refused && turns.waits("a slot").is_ok()
        });
        assert!(user.join().expect("no panic"));
    });
}

/// The build that asks first waits for the target that started before it, and takes the turn when
/// that one stays silent.
#[test]
fn a_silent_target_holds_up_a_build_for_a_moment_only() {
    let (_dir, _run, turns) = turns(4 * GIB);
    for (member, place) in [("a", 0), ("b", 1)] {
        turns.starts(member, place).unwrap();
    }
    let mut line = in_line(&turns, "b", 1);
    let waits = line.ready(1, 0).unwrap().is_none();
    assert!(waits, "a may be about to build");
    let first = in_line(&turns, "a", 0).ready(1, 0).unwrap();
    first.expect("its place is first").end().unwrap();
    let second = line.ready(1, 0).unwrap();
    second.expect("a has spoken").end().unwrap();
    turns.starts("a", 0).unwrap();
    assert!(in_line(&turns, "b", 1).ready(1, 0).unwrap().is_none());
    turns.quiet("a");
    let build = in_line(&turns, "b", 1).ready(1, 0).unwrap();
    build.expect("a waits for another build").end().unwrap();
    turns.starts("a", 0).unwrap();
    let mut late = in_line(&turns, "b", 1);
    late.since = Instant::now().checked_sub(GIVES_WAY).expect("a time");
    let build = late.ready(1, 0).unwrap();
    build.expect("it waited").end().unwrap();
}

/// The run gains four GiB of its own while it has six on loan. The table missed
/// the change. A new loan may arrive before the next look repeats the grant.
#[test]
fn repeating_growth_never_counts_the_loan_twice() {
    let allowance = Allowance {
        memory: 8 * GIB,
        most: None,
    };
    for changed in [false, true] {
        let (_dir, _run, turns) = turns(4 * GIB);
        turns.lend(6 * GIB).unwrap();
        if changed {
            turns.lend(3 * GIB).unwrap();
        }
        let budget = || {
            let bytes = turns.store.lock().unwrap().read().unwrap().unwrap();
            let table: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let own = table["allowance"]["memory"].as_u64().unwrap();
            let lent = table["lent"].as_u64().unwrap();
            (own, lent)
        };
        turns.fund(8, allowance).unwrap();
        if changed {
            assert_eq!(budget(), (8 * GIB, 0), "never above the 11 GiB charged");
            turns.lend(3 * GIB).unwrap();
            assert_eq!(budget(), (8 * GIB, 3 * GIB));
        } else {
            assert_eq!(budget(), (8 * GIB, 2 * GIB));
        }
        let before = budget();
        turns.fund(8, allowance).unwrap();
        assert_eq!(budget(), before, "a repeated grant keeps the loan");
    }
}
