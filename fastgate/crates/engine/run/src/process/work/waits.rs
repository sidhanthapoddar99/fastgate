//! What the waits for room do to a target's time and to its limits, over real commands.

use super::super::{FileLog, Launcher, NativeCase, clock};
use crate::machine::{Share, Tell, WorkCheck};
use fastgate_base::fs::claimed::Claimed;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::owned::{self, WorkPhase};
use fastgate_exec::process::room::Told;
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(3_600);

/// A share whose starts wait as `wait` does, which gets how long each may.
struct Waiting<W>(Arc<W>);

impl<W: Fn(Duration) + Send + Sync + 'static> Share for Waiting<W> {
    fn width(&self) -> u32 {
        2
    }
    fn staging_logs(&self) -> std::io::Result<Option<std::path::PathBuf>> {
        Ok(None)
    }
    fn work_check(&self, tell: Tell) -> Option<WorkCheck> {
        let wait = Arc::clone(&self.0);
        Some(Arc::new(move |phase, until: Option<Instant>, allow| {
            if phase == WorkPhase::Preflight {
                let until = until.expect("no start waits without a limit");
                let began = Instant::now();
                tell(Told::Began(began));
                wait(until.saturating_duration_since(began));
                tell(Told::Ended(Instant::now()));
            }
            allow()
        }))
    }
}

/// Runs `test` with the folder and the two launchers of one target that a target with a command for
/// each of its files has.
fn two_launchers(share: &dyn Share, test: impl FnOnce(&Claimed, [Launcher; 2])) {
    let _adopting = owned::adopt_orphans().expect("the reaper");
    let folder = tempfile::tempdir().expect("a folder");
    owned::own_scratch(folder.path());
    let folder = Claimed::claim(&folder.path().join("target")).expect("the target's folder");
    let log = FileLog::create(&folder, "target.log", share).expect("the log");
    let launch = |name: &str| {
        let own = folder.claim_child(name).expect("a file's folder");
        let env = BTreeMap::new();
        log.launch(folder.path(), &[], &env, &own, None, &Default::default())
            .with_share(share, LIMIT)
    };
    test(&folder, [launch("one"), launch("two")]);
}

fn shell(launcher: &Launcher, script: &str) {
    let argv = ["/bin/sh", "-c", script].map(str::to_owned);
    let ended = launcher.testing(|| launcher.run(&argv, &[], LIMIT, &mut |_| false));
    assert_eq!(ended.expect("the command runs").exit, Some(0));
}

/// How far the target's clock goes in `time`.
fn goes_on_for(time: Duration) -> Duration {
    let from = clock::now();
    std::thread::sleep(time);
    clock::now().duration_since(from)
}

/// A command that hangs beside a start that waits still meets the target's limit. The time in which
/// nothing but the wait goes on is no time of the target.
#[test]
fn a_start_that_waits_stops_the_targets_clock_only_while_no_command_runs() {
    if crate::test_process::reran() {
        return;
    }
    let (asks, asked) = channel::<Sender<()>>();
    let asks = Mutex::new(asks);
    // Each start tells that it waits, and waits until it is let go.
    let share = Waiting(Arc::new(move |_| {
        let (go, gone) = channel();
        lock(&asks).send(go).expect("the test listens");
        gone.recv().expect("the test lets it go");
    }));
    let next = |asked: &Receiver<Sender<()>>| {
        let waits = asked.recv_timeout(Duration::from_secs(30));
        waits.expect("a start waits for room")
    };
    let time = Duration::from_millis(100);
    two_launchers(&share, |target, [one, two]| {
        let folder = target.path();
        let began = Instant::now();
        std::thread::scope(|scope| {
            let runs = "touch runs; until [ -e stop ]; do sleep 0.02; done";
            let first = scope.spawn(|| shell(&one, runs));
            next(&asked).send(()).expect("the first start");
            while !folder.join("runs").exists() {
                assert!(!first.is_finished(), "the first never ran");
                std::thread::sleep(Duration::from_millis(5));
            }
            let second = scope.spawn(|| shell(&two, "true"));
            let waits = next(&asked);
            let beside = goes_on_for(time);
            std::fs::write(folder.join("stop"), "").expect("the first ends");
            first.join().expect("the first ran");
            let alone = goes_on_for(time);
            // Before anything can fail, because a start that still waits would hold the test.
            waits.send(()).expect("the second start");
            second.join().expect("the second ran");
            assert!(beside >= time, "a command runs: {beside:?}");
            assert_eq!(alone, Duration::ZERO, "nothing runs");
        });
        let tested = one.phases().test.expect("commands ran");
        assert!(tested >= time, "{tested:?}");
        assert!(tested + time <= began.elapsed(), "{tested:?}");
    });
}

/// A thread that works for the target is on the target's time whatever it does, also when none of its
/// commands runs: work of fastgate itself that hangs still meets the target's limit. While its own
/// start waits, it runs nothing.
#[test]
fn what_a_thread_of_the_target_does_is_time_of_the_target_except_its_waits() {
    if crate::test_process::reran() {
        return;
    }
    let (asks, asked) = channel::<Sender<()>>();
    let asks = Mutex::new(asks);
    let share = Waiting(Arc::new(move |_| {
        let (go, gone) = channel();
        lock(&asks).send(go).expect("the test listens");
        gone.recv().expect("the test lets it go");
    }));
    let next = || {
        let waits = asked.recv_timeout(Duration::from_secs(30));
        waits.expect("a start waits for room")
    };
    let time = Duration::from_millis(100);
    two_launchers(&share, |_, [one, two]| {
        std::thread::scope(|scope| {
            let (ended, ends) = channel::<()>();
            let (go, gone) = channel::<()>();
            let hangs = scope.spawn(move || {
                one.apart(Instant::now() + LIMIT, |own| {
                    // It waits for room as a command does, and starts none.
                    let _ = own.authorize_native_cases();
                    ended.send(()).expect("the test listens");
                    gone.recv().expect("the test lets it go");
                    Err(Diagnostic::error(&codes::cli::INTERNAL, "no command").boxed())
                });
            });
            let first = next();
            let waits = goes_on_for(time);
            first.send(()).expect("the first start");
            ends.recv().expect("its wait ended");
            let second = scope.spawn(|| shell(&two, "true"));
            let second_start = next();
            let hung = goes_on_for(time);
            // Before anything can fail, because a thread that still waits would hold the test.
            go.send(()).expect("the first ends");
            hangs.join().expect("the first ran");
            second_start.send(()).expect("the second start");
            second.join().expect("the second ran");
            assert_eq!(waits, Duration::ZERO, "only a start that waits");
            assert!(hung >= time, "the first hangs: {hung:?}");
        });
    });
}

/// A native case asks for no room of its own, and beside a start that waits it is on the target's
/// time as a command is.
#[test]
fn a_native_case_is_time_of_the_target_while_a_start_waits() {
    if crate::test_process::reran() {
        return;
    }
    two_launchers(&Waiting(Arc::new(|_| {})), |target, [launcher, _]| {
        let folder = target.claim_child("case").expect("the case's folder");
        let _waits = clock::waiting();
        let from = clock::now();
        // This test program cannot supervise a case, so the case itself fails. Its start and its
        // end are time all the same.
        let _ = launcher.native_case(NativeCase {
            before_start: None,
            cwd: target.path(),
            folder: &folder,
            argv: &["true".to_owned()],
            extra_env: &[],
            own_values: false,
            copy: None,
            cap: LIMIT,
            bytes: 1024,
            low: false,
            stop: None,
            pooled: false,
        });
        assert!(clock::now() > from, "the clock stood still");
    });
}

/// A target with many commands could else wait as long as its limit before each of them.
#[test]
fn the_starts_of_a_target_wait_within_one_limit() {
    if crate::test_process::reran() {
        return;
    }
    let each = Duration::from_millis(50);
    let left = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&left);
    let share = Waiting(Arc::new(move |may| {
        lock(&kept).push(may);
        std::thread::sleep(each);
    }));
    two_launchers(&share, |_, launchers| {
        for launcher in launchers.iter().chain(&launchers) {
            shell(launcher, "true");
        }
    });
    let left = lock(&left);
    assert_eq!(left.len(), 4);
    for (waited, may) in (0..).zip(left.iter()) {
        assert!(*may <= LIMIT - each * waited, "{left:?}");
    }
}
