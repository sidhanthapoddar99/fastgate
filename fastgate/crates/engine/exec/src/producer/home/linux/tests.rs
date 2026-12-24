use super::super::super::{Gate, Home, Producer, Spec, reap};
use super::{LinuxHome, confirm_reaped};
use crate::isolation::systemd::scope::{RunSlice, Slice};
use crate::process::owned::WorkPhase;
use crate::process::{Retire, drain};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn slice() -> Slice {
    RunSlice::fixture(
        "20261210-0000-fixture",
        "app-qfixture",
        Path::new("/sys/fs/cgroup/fixture-manager/app.slice"),
    )
    .target(2)
}

fn home(slice: Option<Slice>) -> LinuxHome {
    LinuxHome::new(slice.map(Arc::new), Duration::from_secs(1))
}

/// Variables of each kind: one a shell cannot export, one any shell binds, and, when `odd`, one
/// no shell can bind.
fn env(odd: bool) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = [("CARGO_FEATURE_a-b", "1"), ("PLAIN", "x")]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    if odd {
        env.push(("odd-name".to_owned(), "y".to_owned()));
    }
    env
}

fn spec<'a>(argv: &'a [String], isolated: bool, odd: bool) -> Spec<'a> {
    Spec {
        argv,
        env: env(odd),
        unexported: &["CARGO_FEATURE_"],
        removed: &[],
        isolated,
        low: false,
        cwd: Path::new("/fixture/root"),
        marker: "/fixture/logs/target.guard0".into(),
    }
}

/// The last words of every start, whatever its prefix.
fn tail() -> [String; 4] {
    ["/usr/bin/env", "CARGO_FEATURE_a-b=1", "wrapper", "runner"].map(str::to_owned)
}

#[test]
fn a_start_composes_the_prefix_then_the_unexported_variables_then_the_argv() {
    let argv = ["wrapper".to_owned(), "runner".to_owned()];
    // Without a slice, a name no shell can bind stays in the environment as it is.
    let composed = home(None)
        .compose(&spec(&argv, false, true))
        .expect("composed");
    assert!(composed.words.ends_with(&tail()), "{:?}", composed.words);
    let names: Vec<&str> = composed
        .environment
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(names.contains(&"odd-name"), "{names:?}");
    assert!(
        !names.contains(&"PLAIN"),
        "a carried name passes the guard: {names:?}"
    );
    assert!(!names.contains(&"CARGO_FEATURE_a-b"), "{names:?}");
    // In a slice every name is carried past the guard.
    let composed = home(Some(slice()))
        .compose(&spec(&argv, false, false))
        .expect("composed");
    assert!(composed.words.ends_with(&tail()), "{:?}", composed.words);
    assert!(
        composed
            .environment
            .iter()
            .all(|(name, _)| name != "PLAIN" && name != "CARGO_FEATURE_a-b"),
        "{:?}",
        composed.environment
    );
}

#[test]
fn a_name_no_shell_can_bind_is_refused_where_it_would_pass_the_guard() {
    let argv = ["runner".to_owned()];
    let refused = |home: LinuxHome, isolated| {
        let fault = home.compose(&spec(&argv, isolated, true));
        fault.expect_err("a name no shell can bind")
    };
    assert_eq!(refused(home(None), true).cause, super::BAD_ISOLATED_NAME);
    let scoped = refused(home(Some(slice())), false);
    assert_eq!(scoped.code.id, super::guard::unavailable("").code.id);
    assert!(
        home(Some(slice()))
            .compose(&spec(&argv, true, false))
            .is_ok()
    );
}

#[test]
fn a_tree_whose_leaders_were_not_all_reaped_is_not_shown_retired() {
    for retired in [Retire::Clean, Retire::Killed, Retire::Unknown] {
        assert_eq!(confirm_reaped(retired, true), retired);
        assert_eq!(confirm_reaped(retired, false), Retire::Unknown);
    }
}

/// systemd takes its time to make the producer's slice, and again its scope. Neither the producer's
/// limit nor its measured time holds any of it.
#[test]
fn a_producer_waits_for_its_scope_on_no_time_of_its_own() {
    const FIXTURE: &str = "FG_TEST_SLOW_PRODUCER_SCOPE";
    const NAME: &str = "a_producer_waits_for_its_scope_on_no_time_of_its_own";
    let slow = Duration::from_millis(500);
    let limit = Duration::from_secs(60);
    if let Some(folder) = std::env::var_os(FIXTURE) {
        let folder = Path::new(&folder);
        let id = format!("slow-{}", std::process::id());
        crate::process::owned::own_scratch(folder);
        let end = crate::isolation::systemd::client::default_deadline();
        let run = RunSlice::start_until(&id, None, end, |_| Ok(())).expect("a run's slice");
        let home = home(Some(run.target(0)));
        let argv = ["sh", "-c", "echo ran"].map(str::to_owned);
        let spec = Spec {
            env: Vec::new(),
            unexported: &[],
            cwd: folder,
            marker: folder.join("marker"),
            ..spec(&argv, false, false)
        };
        let composed = home.compose(&spec).expect("composed");
        let started = Instant::now();
        let gate_end = std::sync::Mutex::new(None);
        let check = |_: WorkPhase,
                     end: Option<Instant>,
                     open: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            *gate_end.lock().unwrap() = end;
            open()
        };
        let mut gate = Gate {
            deadline: Some(started + limit),
            check: Some(&check),
            placed: &mut |_| Ok(()),
        };
        let producer = home
            .start_composed(&composed, folder, &mut gate, None)
            .expect("the scope's time is not the producer's");
        let limits = drain::Limits {
            cap: Some(limit),
            grace: Duration::from_secs(1),
        };
        let mut said = String::new();
        let mut out = |line: &str| said.push_str(line);
        let drained = drain::wait(
            producer,
            &limits,
            started,
            &mut out,
            &mut |_| {},
            &mut || home.kill().is_ok(),
        );
        let mut drained = drained.expect("watched");
        let took = started.elapsed();
        let leader = drained.child.take().expect("the leader");
        crate::producer::reap(leader).expect("reaped");
        run.stop().expect("retire the run's slice");
        assert_eq!(drained.termination, drain::Termination::Natural);
        assert_eq!(said.trim(), "ran");
        let gate_end = gate_end.into_inner().unwrap().expect("asked at the gate");
        assert!(
            gate_end >= started + limit + slow * 2,
            "the limit held systemd's time"
        );
        let wall = drained.wall.expect("a measured time");
        assert!(wall + slow * 2 <= took, "{wall:?} of {took:?}");
        return;
    }
    if !crate::isolation::systemd::cgroup::manager::available() {
        return;
    }
    let slow = Rule::on("StartTransientUnit").before(move |_| std::thread::sleep(slow));
    let bus = FakeSystemd::start(vec![slow]).expect("fake bus");
    let folder = tempfile::tempdir().expect("a folder");
    let output = bus
        .point(&mut crate::rerun::again(module_path!(), NAME))
        .env(FIXTURE, folder.path())
        .output()
        .expect("run the child");
    crate::rerun::passed(&output, NAME);
}

/// A busy machine can wake fastgate long after a limit, when the command has already ended.
#[test]
fn a_command_that_ended_before_its_late_stop_had_started() {
    let home = Home::own(None, Duration::from_secs(1));
    let ended = std::process::Command::new("true").spawn().expect("starts");
    let ended = Producer::from_child(ended);
    ended.leader.wait_ended().expect("it ended");
    let pid = ended.id();
    let limits = drain::Limits {
        cap: Some(Duration::ZERO),
        grace: Duration::ZERO,
    };
    let drained = drain::wait(
        ended,
        &limits,
        Instant::now() - Duration::from_secs(1),
        &mut |_| {},
        &mut |_| {},
        &mut || home.workload_observed(pid, Path::new("/fixture/marker")),
    );
    let mut drained = drained.expect("watched");
    reap(drained.child.take().expect("the leader")).expect("reaped");
    assert_eq!(drained.termination, drain::Termination::WorkloadCap);
}
