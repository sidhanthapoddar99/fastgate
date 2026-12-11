//! The darwin producer rules over real processes, read through `/proc` on Linux.

use super::*;
use std::sync::Mutex as StdMutex;

type Calls = Arc<StdMutex<Vec<String>>>;

fn spec<'a>(argv: &'a [String], cwd: &'a std::path::Path) -> Spec<'a> {
    Spec {
        argv,
        env: Vec::new(),
        unexported: &[],
        isolated: false,
        cwd,
        marker: cwd.join("unused-marker"),
    }
}

fn sh(script: &str) -> Vec<String> {
    vec!["/bin/sh".into(), "-c".into(), script.into()]
}

/// A check that logs each phase and refuses the final one when `refuse` is set, never calling
/// its authorization then.
fn logging_check(
    calls: Calls,
    refuse: bool,
) -> impl Fn(
    WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
+ Send
+ Sync
+ 'static {
    move |phase, _, authorize| {
        lock(&calls).push(format!("{phase:?}"));
        if phase == WorkPhase::Handoff && refuse {
            return Err(Diagnostic::error(&code::CANNOT_START, "fixture: no room").boxed());
        }
        let out = authorize();
        if phase == WorkPhase::Handoff {
            lock(&calls).push("authorized".into());
        }
        out
    }
}

#[test]
fn a_refused_handoff_starts_nothing_because_the_spawn_is_its_authorization() {
    let root = tempfile::tempdir().expect("fixture");
    let ran = root.path().join("ran");
    let argv = sh(&format!(": > '{}'", ran.display()));
    let calls = Calls::default();
    let check = logging_check(Arc::clone(&calls), true);
    let groups = Groups::new(None, Duration::from_secs(1));
    let mut placed = |_: u32| -> std::io::Result<()> { panic!("nothing was placed") };
    let refused = groups.start(
        &spec(&argv, root.path()),
        &mut Gate {
            deadline: None,
            check: Some(&check),
            placed: &mut placed,
        },
    );
    assert!(refused.is_err(), "the refusal comes back");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ran.exists(), "a refused handoff started the producer");
    assert_eq!(*lock(&calls), ["Preflight", "Handoff"]);
    assert!(lock(&groups.held).is_empty(), "no group is held");
}

#[test]
fn an_authorized_start_spawns_inside_the_final_check_and_places_before_returning() {
    let root = tempfile::tempdir().expect("fixture");
    let argv = sh("echo out; echo err >&2");
    let calls = Calls::default();
    let check = logging_check(Arc::clone(&calls), false);
    let groups = Groups::new(None, Duration::from_secs(1));
    let mut placed = |pid: u32| -> std::io::Result<()> {
        lock(&calls).push(format!("placed {}", pid > 0));
        Ok(())
    };
    let started = groups
        .start(
            &spec(&argv, root.path()),
            &mut Gate {
                deadline: None,
                check: Some(&check),
                placed: &mut placed,
            },
        )
        .expect("started");
    assert_eq!(
        *lock(&calls),
        ["Preflight", "Handoff", "authorized", "placed true"]
    );
    let read = |stream: Option<Box<dyn std::io::Read>>| {
        let mut text = String::new();
        stream
            .expect("piped")
            .read_to_string(&mut text)
            .expect("read");
        text
    };
    assert_eq!(read(started.stdout.map(|s| Box::new(s) as _)), "out\n");
    assert_eq!(read(started.stderr.map(|s| Box::new(s) as _)), "err\n");
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");
}

#[test]
fn the_leader_stays_unreaped_after_its_exit_until_its_group_is_shown_empty() {
    let root = tempfile::tempdir().expect("fixture");
    let argv = sh("sleep 0.2; exit 3");
    let groups = Groups::new(None, Duration::from_secs(2));
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &spec(&argv, root.path()),
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    let pid = started.leader.id();
    assert_eq!(started.leader.wait_ended(), Ok(Ending::Exited(3)));
    assert!(
        unreaped(pid),
        "the wait reaped the leader, so its group's number could name other work"
    );
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    assert!(!unreaped(pid), "the retirement reaps the leader");
    started
        .leader
        .reap()
        .expect("an already reaped leader releases cleanly");
}

#[test]
fn a_tree_that_outlives_its_leader_past_the_grace_is_killed_and_reported() {
    let root = tempfile::tempdir().expect("fixture");
    let argv = sh("sleep 30 & sleep 0.2; exit 0");
    let groups = Groups::new(None, Duration::from_millis(300));
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &spec(&argv, root.path()),
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Killed, "{:?}", retired.fault);
}

#[test]
fn a_kill_ends_a_running_group_and_its_retirement_follows() {
    let root = tempfile::tempdir().expect("fixture");
    let argv = sh("sleep 0.2; sleep 30");
    let groups = Groups::new(None, Duration::from_secs(5));
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &spec(&argv, root.path()),
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    std::thread::sleep(Duration::from_millis(400));
    // The peak is a lower bound sampled while the group runs, so a live group gives one or none,
    // never zero.
    assert_ne!(groups.peak(), Some(0), "a sampled peak is never zero");
    groups.kill().expect("killed");
    assert!(matches!(
        started.leader.wait_ended(),
        Ok(Ending::Signaled(9))
    ));
    assert_eq!(groups.retire(Vec::new()).retire, Retire::Clean);
}

#[test]
fn an_isolated_program_is_found_on_fastgates_own_path() {
    let found = resolve("sh", Some("/nonexistent:/bin:/usr/bin".into()));
    assert!(found.is_absolute() && found.ends_with("sh"), "{found:?}");
    assert_eq!(resolve("./tool", None), PathBuf::from("./tool"));
    assert_eq!(
        resolve("missing-tool", Some("/bin".into())),
        PathBuf::from("missing-tool")
    );
}
