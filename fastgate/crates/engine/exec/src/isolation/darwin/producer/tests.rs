//! The darwin producer rules over real processes, read through `/proc` on Linux.

use super::*;
use std::sync::Mutex as StdMutex;

type Calls = Arc<StdMutex<Vec<String>>>;

fn composed(words: &[String]) -> Composed {
    Composed {
        words: words.to_vec(),
        environment: Vec::new(),
        removed: Vec::new(),
        isolated: false,
        low: false,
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
        &composed(&argv),
        root.path(),
        &mut Gate {
            deadline: None,
            check: Some(&check),
            placed: &mut placed,
        },
    );
    assert!(refused.is_err(), "the refusal comes back");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ran.exists(), "a refused handoff started the producer");
    assert_eq!(*lock(&calls), ["Handoff"]);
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
            &composed(&argv),
            root.path(),
            &mut Gate {
                deadline: None,
                check: Some(&check),
                placed: &mut placed,
            },
        )
        .expect("started");
    assert_eq!(*lock(&calls), ["Handoff", "authorized", "placed true"]);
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
            &composed(&argv),
            root.path(),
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
            &composed(&argv),
            root.path(),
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
            &composed(&argv),
            root.path(),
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

/// Starts `script` as a group of `groups` with no queue checks, and waits for its `ready` file.
fn start_ready(groups: &Groups, script: &str, root: &std::path::Path) -> Started {
    let argv = sh(script);
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &composed(&argv),
            root,
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    let ready = root.join("ready");
    let end = Instant::now() + Duration::from_secs(60);
    while !ready.exists() {
        assert!(Instant::now() < end, "the group never got ready");
        std::thread::sleep(Duration::from_millis(10));
    }
    started
}

/// A stop asks each group to end before it ends it hard: a member that ends when asked ends on
/// its own, and the group is shown empty.
#[test]
fn an_end_asks_each_group_to_end_on_its_own_first() {
    let root = tempfile::tempdir().expect("fixture");
    let said = root.path().join("said");
    let script = format!(
        "trap 'echo asked > \"{}\"; exit 0' TERM; touch ready; sleep 30 & wait",
        said.display()
    );
    let groups = Groups::new(None, Duration::from_secs(1));
    let started = start_ready(&groups, &script, root.path());
    groups.end(Duration::from_secs(5)).expect("ended");
    assert_eq!(std::fs::read_to_string(&said).expect("asked"), "asked\n");
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");
}

/// A member that ignores the request is ended hard once the grace has passed.
#[test]
fn an_end_ends_hard_what_ignores_the_request() {
    let root = tempfile::tempdir().expect("fixture");
    let groups = Groups::new(None, Duration::from_secs(1));
    let started = start_ready(&groups, "trap '' TERM; touch ready; sleep 150", root.path());
    groups.end(Duration::from_millis(300)).expect("ended");
    let ended = started.leader.wait_ended();
    assert!(
        matches!(ended, Ok(Ending::Signaled(9))),
        "it ended by itself"
    );
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");
}

/// Every group a home starts is reachable by a stop that has no home in hand.
#[test]
fn a_started_group_is_live_until_its_home_lets_it_go() {
    let root = tempfile::tempdir().expect("fixture");
    let groups = Groups::new(None, Duration::from_secs(1));
    let started = start_ready(&groups, "touch ready; exit 0", root.path());
    assert!(live().iter().any(|g| Arc::ptr_eq(g, &started.leader.group)));
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");
}

/// A worker leads the group and has its suite in a group of its own. Asked to end, it asks the suite
/// itself, or ends and leaves it. The suite is asked once either way, and cleans up.
#[test]
fn an_end_asks_a_worker_alone_and_what_it_leaves_behind() {
    for (how, asked) in [
        // Late enough for the suite to tell this request from another one.
        (
            "sleep 0.3; kill -TERM $suite; wait $suite; exit",
            "the worker asks",
        ),
        ("exit", "the worker leaves it"),
    ] {
        let root = tempfile::tempdir().expect("fixture");
        let suite = "trap \"echo term >> said; sleep 0.5 && echo cleaned >> said\" TERM; \
                     touch ready; until grep -qs cleaned said; do sleep 0.1; done";
        let worker = format!(
            "/usr/bin/perl -e 'setpgrp(0,0); exec @ARGV' /bin/sh -c '{suite}' </dev/null >/dev/null 2>&1 & \
             suite=$!; trap '{how}' TERM; wait $suite"
        );
        let groups = Groups::new(None, Duration::from_secs(1));
        let started = start_ready(&groups, &worker, root.path());
        {
            let mut group = lock(&started.leader.group);
            group.passes_a_stop_on = true;
            // Its watch finds the suite's own group.
            let _ = group.try_wait();
        }
        groups.end(Duration::from_secs(5)).expect("ended");
        let said = std::fs::read_to_string(root.path().join("said")).unwrap_or_default();
        assert_eq!(said, "term\ncleaned\n", "{asked}");
        started.leader.wait_ended().expect("ended");
        let retired = groups.retire(Vec::new());
        assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
        started.leader.reap().expect("released");
    }
}

/// Two-layer Darwin stop: the coordinator holds the worker group; the worker runs a suite in its
/// own process group (same session, as `Group::spawn` does on macOS) and forwards one SIGTERM on
/// catching SIGTERM. The suite restores default SIGTERM inside its cleanup handler (like a real
/// wrapper that traps once and cleans up), so a second SIGTERM kills it before cleanup finishes.
#[test]
fn a_two_layer_polite_stop_delivers_sigterm_once_to_a_suite_in_its_own_group() {
    let root = tempfile::tempdir().expect("fixture");
    let term_log = root.path().join("suite-terms");
    let cleaned = root.path().join("suite-cleaned");
    let suite_script = format!(
        r#"
cleanup() {{
  printf 'term\n' >> "{terms}"
  trap - TERM
  sleep 0.3
  kill "$child" 2>/dev/null
  printf 'cleaned\n' > "{cleaned}"
  exit 0
}}
trap cleanup TERM
touch "{ready}"
sleep 30 &
child=$!
wait "$child"
"#,
        terms = term_log.display(),
        cleaned = cleaned.display(),
        ready = root.path().join("ready").display(),
    );
    // Place the suite in its own process group within the same session (as `Group::spawn` does).
    let worker_script = format!(
        r#"
/usr/bin/perl -e 'setpgrp(0,0); exec @ARGV' /bin/sh -c '{suite}' </dev/null >/dev/null 2>&1 &
suite_pid=$!
stop_suite() {{
  sleep 0.05
  kill -TERM -- "-$suite_pid" 2>/dev/null || kill -TERM "$suite_pid" 2>/dev/null
  wait "$suite_pid"
  exit 130
}}
trap stop_suite TERM
wait "$suite_pid"
"#,
        suite = suite_script.replace('\'', "'\\''"),
    );
    let groups = Groups::new(None, Duration::from_secs(2));
    let started = start_ready(&groups, &worker_script, root.path());
    // Let the coordinator's watch scan discover the suite in its own process group.
    {
        let mut group = lock(&started.leader.group);
        let _ = group.try_wait();
    }
    groups
        .signal_leaders_polite()
        .expect("polite stop sent to leader");
    let _ = started.leader.wait_ended().expect("worker ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");

    let terms = std::fs::read_to_string(&term_log).unwrap_or_default();
    assert_eq!(
        terms.lines().count(),
        1,
        "suite in its own group must receive SIGTERM exactly once, got: {terms:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&cleaned).ok().as_deref(),
        Some("cleaned\n"),
        "a second SIGTERM must not abort suite cleanup"
    );
}

#[test]
fn retire_within_zero_kills_a_surviving_helper_without_a_fresh_normal_grace() {
    let root = tempfile::tempdir().expect("fixture");
    let argv = sh("sleep 90 >/dev/null 2>&1 & exit 0");
    let normal = Duration::from_secs(60);
    let groups = Groups::new(None, normal);
    let mut placed = |_: u32| -> std::io::Result<()> { Ok(()) };
    let started = groups
        .start(
            &composed(&argv),
            root.path(),
            &mut Gate {
                deadline: None,
                check: None,
                placed: &mut placed,
            },
        )
        .expect("started");
    started.leader.wait_ended().expect("leader ended");
    let begin = Instant::now();
    let retired = groups.retire_within(Vec::new(), Duration::ZERO);
    assert_eq!(retired.retire, Retire::Killed, "{:?}", retired.fault);
    assert!(begin.elapsed() < normal, "it waited the normal grace");
    started.leader.reap().expect("released");
}

#[test]
fn wait_empty_registers_newly_discovered_members_and_rechecks_before_blocking() {
    use super::super::watch::{Event, ForkEvents};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ProbeQueue {
        watched: Arc<StdMutex<Vec<u32>>>,
        waited: Arc<AtomicBool>,
    }

    impl ForkEvents for ProbeQueue {
        fn watch(&mut self, pid: u32) -> Result<(), String> {
            lock(&self.watched).push(pid);
            // Simulate the watched process exiting between registration and the recount, without
            // acquiring the group mutex (which `sync_group_watches` already holds).
            let raw = nix::unistd::Pid::from_raw(pid as i32);
            let _ = nix::sys::signal::killpg(raw, nix::sys::signal::Signal::SIGKILL);
            let until = Instant::now() + Duration::from_secs(2);
            while !unreaped(pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
        fn drain(&mut self) -> Result<Vec<Event>, String> {
            Ok(Vec::new())
        }
        fn wait(&mut self, _wait: Duration) -> Result<Vec<Event>, String> {
            self.waited.store(true, Ordering::SeqCst);
            Ok(Vec::new())
        }
    }

    let root = tempfile::tempdir().expect("fixture");
    let groups = Groups::new(None, Duration::from_secs(2));
    let started = start_ready(&groups, "touch ready; exec sleep 30", root.path());
    let watched = Arc::new(StdMutex::new(Vec::new()));
    let waited = Arc::new(AtomicBool::new(false));
    let queue = ProbeQueue {
        watched: Arc::clone(&watched),
        waited: Arc::clone(&waited),
    };
    let held = lock(&groups.held).clone();
    let remaining = wait_empty_with(
        &held,
        Instant::now() + Duration::from_secs(5),
        Some(Box::new(queue)),
    );
    assert!(
        remaining.is_empty(),
        "recount after registration must observe exit"
    );
    assert!(
        lock(&watched).contains(&started.leader.id()),
        "live member must be registered on ForkEvents"
    );
    assert!(
        !waited.load(Ordering::SeqCst),
        "wait must not block when the recount after registration already finds the group empty"
    );
    started.leader.wait_ended().expect("ended");
    let retired = groups.retire(Vec::new());
    assert_eq!(retired.retire, Retire::Clean, "{:?}", retired.fault);
    started.leader.reap().expect("released");
}
