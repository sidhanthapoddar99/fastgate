use super::store::TABLE;
use super::*;
use fastgate_base::fs::claimed::Claimed as Folder;

const GIB: u64 = 1 << 30;
const ANY: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};

/// A run with `memory`, whose table lies in memory: the test's folder stands for that.
fn turns(memory: u64) -> (tempfile::TempDir, Folder, Turns) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Folder::claim(&dir.path().join("run")).expect("claimed");
    let place = Place {
        run: &run,
        memory: Some(dir.path()),
    };
    let turns = Turns::open(place, Allowance { memory, most: None }, 8).expect("made");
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
    let build = turns
        .line("a", 0)
        .ready(8, 0)
        .unwrap()
        .expect("all is free");
    assert_eq!(build.jobs(), Some(1), "it leaves room for one case");
    assert!(full(&turns));
    build.end().unwrap();
    assert!(!full(&turns));
    let build = turns.line("a", 0).ready(8, 0).unwrap().expect("free again");
    let why = build.keep("its call's processes could not be shown gone");
    assert_eq!(
        why,
        "the memory of `a` stays charged: its call's processes could not be shown gone"
    );
    let unlike = Allowance {
        memory: 0,
        most: None,
    };
    let other = Turns::open(joins(&run), unlike, 1).expect("another worker's view");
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
        let mut line = turns.line("a", 0).alone(alone);
        let build = line.ready(8, 0).unwrap().expect("all is free");
        assert_eq!(build.jobs(), Some(jobs), "alone: {alone}");
        build.end().unwrap();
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
    let coordinator = Turns::open(joins(&run), allowance, 8).expect("the same table");
    let minute = Duration::from_secs(60);
    for (busy, lasts, starts) in [
        (Some(idle), Duration::ZERO, false),
        (None, minute, false),
        (Some(idle), minute, true),
    ] {
        assert!(launch().is_none(), "it waits");
        coordinator.look(Some(idle), lasts).unwrap();
        coordinator.look(busy, lasts).unwrap();
        std::thread::sleep(Duration::from_millis(5));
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
    let build = turns.line("a", 0).ready(1, 0).unwrap().expect("free");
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

/// A return that cannot be written leaves the memory charged with no one to free it, so this
/// process stops, even once the table can be written again.
#[cfg(unix)]
#[test]
fn a_return_that_cannot_be_written_stops_this_process() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, _run, turns) = turns(4 * GIB);
    let case = turns
        .launch(("a", 0), ANY, (GIB, None))
        .unwrap()
        .expect("free");
    let disk = turns.store.folder.path().to_owned();
    let memory = dir.path().join(disk.file_name().expect("a name"));
    let set = |mode| {
        for folder in [&disk, &memory] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("set");
        }
    };
    set(0o500);
    let probe = |folder: &std::path::PathBuf| std::fs::write(folder.join("probe"), b"").is_ok();
    let writable = probe(&disk) || probe(&memory);
    let ended = case.end();
    set(0o700);
    if writable {
        // An account that ignores permissions cannot stage this failure.
        return;
    }
    let why = ended.expect_err("the return was not written");
    assert!(why.contains("could not be given back"), "{why}");
    assert_eq!(
        turns.waits("a slot"),
        Err(why),
        "every later wait of it ends"
    );
}

#[test]
fn a_build_that_gives_up_leaves_the_line_and_the_turn() {
    let (_dir, _run, turns) = turns(4 * GIB);
    let case = turns
        .launch(("b", 1), ANY, (3 * GIB, None))
        .unwrap()
        .expect("free");
    let mut first = turns.line("a", 0);
    assert!(
        first.ready(8, 0).unwrap().is_none(),
        "it waits for the case"
    );
    let mut second = turns.line("c", 1);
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
    let other = Turns::open(joins(&run), unlike, 1).expect("the same table");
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
    let newer = good.replacen(&version(table::VERSION), &version(table::VERSION + 1), 1);
    for bad in ["", "{", &newer] {
        turns.store.lock().unwrap().write(bad.as_bytes()).unwrap();
        assert!(turns.launch(("a", 0), ANY, (GIB, None)).is_err(), "{bad}");
        assert!(turns.line("a", 0).ready(1, 0).is_err(), "{bad}");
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
    let build = turns.line("a", 0).ready(1, 0).unwrap().expect("free");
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
    let build = first.line("a", 0).ready(1, 0).unwrap().expect("free");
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
    let mut line = turns.line("b", 1);
    let waits = line.ready(1, 0).unwrap().is_none();
    assert!(waits, "a may be about to build");
    let first = turns.line("a", 0).ready(1, 0).unwrap();
    first.expect("its place is first").end().unwrap();
    let second = line.ready(1, 0).unwrap();
    second.expect("a has spoken").end().unwrap();
    turns.starts("a", 0).unwrap();
    assert!(turns.line("b", 1).ready(1, 0).unwrap().is_none());
    turns.quiet("a");
    let build = turns.line("b", 1).ready(1, 0).unwrap();
    build.expect("a waits for another build").end().unwrap();
    turns.starts("a", 0).unwrap();
    let mut late = turns.line("b", 1);
    late.since = Instant::now().checked_sub(GIVES_WAY).expect("a time");
    let build = late.ready(1, 0).unwrap();
    build.expect("it waited").end().unwrap();
}

/// Cargo's side of the pipe of `build`: takes at most `tokens`, as its compilers do.
#[cfg(target_os = "linux")]
fn compilers(build: &Grant) -> Tokens {
    let folder = build.tokens().and_then(Path::parent).expect("a pipe");
    Tokens::of(folder)
}

/// The tokens follow the table: a wider run adds some, and a narrower one takes those that no
/// compiler has. What a compiler has stays charged until it puts it back.
#[cfg(target_os = "linux")]
#[test]
fn the_tokens_of_a_build_follow_the_threads_of_its_run() {
    let (_dir, _run, turns) = turns(64 * GIB);
    turns.width(Some(1)).unwrap();
    let build = turns.line("a", 0).ready(16, 0).unwrap().expect("free");
    assert_eq!(build.jobs(), Some(1));
    let cargo = compilers(&build);
    assert_eq!(cargo.take(9).unwrap(), 0, "its one job is Cargo's own");
    assert_eq!(turns.width(Some(8)), Ok(8));
    assert_eq!(cargo.take(5).unwrap(), 5, "five compilers start");
    assert_eq!(turns.width(Some(2)), Ok(6), "two tokens were free");
    assert_eq!(cargo.take(9).unwrap(), 0);
    cargo.add(3).unwrap();
    assert_eq!(turns.width(None), Ok(3), "three compilers ended");
    cargo.add(2).unwrap();
    assert_eq!(turns.width(None), Ok(2));
    assert_eq!(cargo.take(9).unwrap(), 1, "one for its second job");
    assert_eq!(build.end_build(), Ok(8));
}

/// Tokens that cannot be added are no jobs: the memory and the threads are free for others at once.
#[cfg(target_os = "linux")]
#[test]
fn a_build_that_gets_no_tokens_is_not_charged_for_them() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(3)).unwrap();
    let build = turns.line("a", 0).ready(8, 0).unwrap().expect("free");
    std::fs::remove_file(build.tokens().expect("a pipe")).unwrap();
    assert_eq!(turns.width(Some(8)), Ok(3));
    assert_eq!(turns.width(None), Ok(3));
    let rest = turns.launch(("b", 1), ANY, (11 * GIB, None)).unwrap();
    rest.expect("all but three jobs are free").end().unwrap();
    assert_eq!(build.end_build(), Ok(3));
}

/// A process was killed after it charged the build for seven more jobs and before it gave them. Nobody
/// can tell whether the build has them, so their memory stays charged until it ends. They keep none
/// of the threads that the run gives back.
#[cfg(target_os = "linux")]
#[test]
fn jobs_that_a_killed_process_did_not_give_keep_no_thread() {
    for given in [0, 7] {
        let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
        turns.width(Some(1)).unwrap();
        let build = turns.line("a", 0).ready(8, 0).unwrap().expect("free");
        let held = turns.store.lock().unwrap();
        let (mut table, _) = read(&held)
            .unwrap()
            .next("", Ask::Width { slots: Some(8) })
            .unwrap();
        table.tells(7);
        write(&held, &table).unwrap();
        drop(held);
        let cargo = compilers(&build);
        cargo.add(given).unwrap();
        assert_eq!(turns.width(None), Ok(1));
        assert_eq!(cargo.take(9).unwrap(), given, "nobody gives them again");
        assert_eq!(turns.width(Some(2)), Ok(1));
        let case = turns.launch(("b", 1), ANY, (2 * GIB, None)).unwrap();
        assert!(case.is_none(), "the build may use that memory");
        // What comes back is free again.
        cargo.add(given).unwrap();
        turns.width(None).unwrap();
        let case = turns.launch(("b", 1), ANY, (2 * GIB, None)).unwrap();
        assert_eq!(case.is_some(), given > 0);
        case.map(Grant::end).transpose().unwrap();
        turns.no_launch(("b", 1)).unwrap();
        build.end().unwrap();
        let next = turns.line("c", 2).ready(8, 0).unwrap().expect("free");
        assert_eq!((next.jobs(), turns.width(Some(8))), (Some(2), Ok(8)));
        next.end().unwrap();
    }
}

/// A process was killed after it gave the build seven jobs and before it said so. They keep no thread,
/// so none is subtracted when the run gets narrower and takes them back.
#[cfg(target_os = "linux")]
#[test]
fn jobs_that_keep_no_thread_give_none_back() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(3)).unwrap();
    let cases = ["b", "c"].map(|name| turns.launch((name, 1), ANY, (GIB / 2, None)).unwrap());
    turns.width(Some(1)).unwrap();
    let build = turns.line("a", 0).ready(8, 0).unwrap().expect("free");
    let held = turns.store.lock().unwrap();
    let (mut table, _) = read(&held)
        .unwrap()
        .next("", Ask::Width { slots: Some(8) })
        .unwrap();
    let more = table.jobs().unwrap() - 1;
    table.tells(more);
    write(&held, &table).unwrap();
    drop(held);
    compilers(&build).add(more).unwrap();
    assert!(more >= 3, "{more}");
    assert_eq!(turns.width(Some(2)), Ok(3), "two cases and one job run");
    for case in cases {
        case.expect("free").end().unwrap();
    }
    assert_eq!(turns.width(None), Ok(1));
    build.end().unwrap();
}

/// The pipe of a build that keeps its jobs is gone before the build starts, and the next build has
/// its own.
#[cfg(target_os = "linux")]
#[test]
fn a_build_that_keeps_its_jobs_has_no_pipe() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    turns.width(Some(1)).unwrap();
    let mut build = turns.line("a", 0).ready(8, 0).unwrap().expect("free");
    let pipe = build.tokens().expect("a pipe").to_owned();
    turns.width(Some(3)).unwrap();
    build.keeps_its_jobs().unwrap();
    assert_eq!((build.jobs(), build.tokens()), (Some(3), None));
    assert!(!pipe.exists());
    assert_eq!(turns.width(Some(8)), Ok(3));
    assert_eq!(build.end_build(), Ok(3));
    let next = turns.line("b", 1).ready(8, 0).unwrap().expect("free");
    assert_eq!((next.jobs(), next.tokens()), (Some(8), Some(&*pipe)));
    next.end().unwrap();
}

/// A killed Cargo takes the tokens of its compilers along. They go with its build, so the next one
/// gets every job and the memory is whole. Its pipe is gone too, for whoever reads the run's folder.
#[cfg(target_os = "linux")]
#[test]
fn a_killed_build_takes_no_job_from_the_next_one() {
    let (_dir, _run, turns) = turns(17 * GIB + GIB / 2);
    let build = turns.line("a", 0).ready(8, 0).unwrap().expect("free");
    assert_eq!(build.jobs(), Some(8));
    let pipe = build.tokens().expect("a pipe").to_owned();
    // A program that outlives its build still has the pipe open.
    let held = std::fs::File::options().read(true).write(true).open(&pipe);
    let held = held.expect("open");
    assert_eq!(compilers(&build).take(7).unwrap(), 7);
    build.end().unwrap();
    assert!(!pipe.exists());
    let next = turns.line("b", 1).ready(8, 0).unwrap().expect("free again");
    assert_eq!(next.jobs(), Some(8));
    assert_eq!(compilers(&next).take(9).unwrap(), 7, "a pipe of its own");
    drop(held);
    next.end().unwrap();
    assert!(!full(&turns));
}
