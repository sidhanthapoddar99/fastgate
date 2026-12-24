use super::*;
use crate::isolation::group::tree;
use crate::isolation::systemd::scope;
use crate::process::guard;
use crate::rerun;
use crate::scratch::Scratch;
use fastgate_base::test_wait::HUNG;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn a_capture_cap_before_or_after_exec_is_a_timeout() {
    let limit = Duration::from_millis(100);
    for termination in [
        drain::Termination::StartupCap,
        drain::Termination::WorkloadCap,
    ] {
        let result = verify_completion(termination, limit, Retire::Clean, false);
        assert!(
            matches!(result, Err(Failed::Timeout(actual)) if actual == limit),
            "{result:?}"
        );
    }
}

#[test]
fn a_requested_stop_accepts_verified_forced_retirement() {
    let limit = Duration::from_secs(10);
    let result = verify_completion(drain::Termination::Stopped, limit, Retire::Killed, false);
    assert!(result.is_ok(), "{result:?}");
    for (termination, retired, abandoned) in [
        (drain::Termination::Natural, Retire::Killed, false),
        (drain::Termination::Stopped, Retire::Unknown, false),
        (drain::Termination::Stopped, Retire::Killed, true),
    ] {
        let result = verify_completion(termination, limit, retired, abandoned);
        assert!(matches!(result, Err(Failed::Incomplete(_))), "{result:?}");
    }
}

#[test]
fn an_observed_capture_confirms_the_requested_stop() {
    const FIXTURE: &str = "FG_TEST_OBSERVED_CAPTURE_STOP";
    if std::env::var_os(FIXTURE).is_some() {
        assert_observed_capture_stops();
        return;
    }

    // The fallback takes an exclusive lease in the fixture process.
    rerun_leased("an_observed_capture_confirms_the_requested_stop", FIXTURE);
}

fn assert_observed_capture_stops() {
    let session = Session::under(None, |_| Ok(())).unwrap();
    let mut command = Command::new("sleep");
    command.arg("30");
    let check = |_, _, authorize: &mut dyn FnMut() -> fastgate_diag::Result<()>| authorize();
    let run = session.run_redirected_observed(
        &command,
        Duration::from_secs(10),
        Sink::Both(tempfile::tempfile().unwrap()),
        &check,
        &mut |pid| pid.is_some(),
    );
    assert_eq!(run.exit.unwrap(), ObservedExit::Stopped);
    assert!(run.wall.is_some());
    assert_eq!(
        run.retired,
        Retired::Proved,
        "a stopped tree is shown retired"
    );
}

/// systemd takes its time to make a command's slice, and again its scope. Neither the command's
/// limit nor its measured time holds any of it.
#[test]
fn a_command_waits_for_its_scope_on_no_time_of_its_own() {
    const FIXTURE: &str = "FG_TEST_SLOW_SCOPE";
    const NAME: &str = "a_command_waits_for_its_scope_on_no_time_of_its_own";
    let slow = Duration::from_millis(500);
    if std::env::var_os(FIXTURE).is_some() {
        return assert_placing_is_no_time_of_the_command(slow * 2);
    }
    if !crate::isolation::systemd::cgroup::manager::available() {
        return;
    }
    let slow = Rule::on("StartTransientUnit").before(move |_| std::thread::sleep(slow));
    let bus = FakeSystemd::start(vec![slow]).expect("fake bus");
    let output = bus
        .point(&mut rerun::again(module_path!(), NAME))
        .env(FIXTURE, "1")
        .output()
        .expect("run the child");
    rerun::passed(&output, NAME);
}

fn assert_placing_is_no_time_of_the_command(placing: Duration) {
    let session = Session::new().expect("a session");
    let ends = std::sync::Mutex::new(Vec::new());
    let check = |_: owned::WorkPhase,
                 end: Option<std::time::Instant>,
                 open: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        ends.lock().unwrap().push(end.expect("the command's limit"));
        open()
    };
    let said = tempfile::NamedTempFile::new().expect("an output file");
    let began = std::time::Instant::now();
    let run = session.run_redirected_observed(
        Command::new("echo").arg("ran"),
        Duration::from_secs(60),
        Sink::Both(said.reopen().expect("the output file")),
        &check,
        &mut |_| false,
    );
    let took = began.elapsed();
    assert_eq!(run.exit.expect("it ran"), ObservedExit::Exited(Some(0)));
    assert_eq!(std::fs::read_to_string(said.path()).unwrap(), "ran\n");
    let ends = ends.into_inner().unwrap();
    assert_eq!(ends.len(), 2, "one check before the start, one at the gate");
    assert!(
        ends[1] >= ends[0] + placing,
        "the limit held systemd's time"
    );
    let wall = run.wall.expect("a measured time");
    assert!(wall + placing <= took, "{wall:?} of {took:?}");
}

/// A capture's own scope ends as a whole on an OOM kill even after systemd reset its group bit,
/// and the capture is no pass. Its shell would otherwise outlive the killed subshell and exit 0.
#[test]
fn a_capture_scope_ends_whole_on_an_oom_kill_and_is_no_pass() {
    const FIXTURE: &str = "FG_TEST_CAPTURE_SCOPE_OOM";
    if std::env::var_os(FIXTURE).is_some() {
        assert_capture_scope_ends_whole();
        return;
    }
    assert_not_skipped(&rerun_leased(
        "a_capture_scope_ends_whole_on_an_oom_kill_and_is_no_pass",
        FIXTURE,
    ));
}

fn assert_capture_scope_ends_whole() {
    // The payload caps its own scope and puts the group bit back to 0, as systemd may. The
    // subshell and its pipeline offer themselves first, so the kernel's kills never reach the
    // shell.
    const SCRIPT: &str = r#"cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)
case "$cg" in *.scope) ;; *) echo unscoped; exit 0 ;; esac
echo 134217728 > "$cg/memory.max" && echo 0 > "$cg/memory.oom.group" || exit 3
echo 0 > "$cg/memory.swap.max" 2>/dev/null
( echo 1000 > /proc/self/oom_score_adj; x=$(head -c 536870912 /dev/zero | tr '\0' a) )
echo survived
sleep 20"#;
    let session = Session::new().expect("a capture session");
    let began = std::time::Instant::now();
    let result = session.run(
        Command::new("sh").args(["-c", SCRIPT]),
        Duration::from_secs(60),
        4096,
    );
    if matches!(&result, Ok(out) if out.stdout.contains("unscoped")) {
        eprintln!("skipped: no user manager gives the capture a scope");
        return;
    }
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "the shell outlived the kill: {result:?}"
    );
    assert!(
        matches!(&result, Err(Failed::Incomplete(why)) if why.contains("for memory")),
        "{result:?}"
    );
}

/// systemd-oomd kills by signal and marks the scope, and the kernel counts nothing, so a capture
/// whose scope it marked is no pass even when its leader exits 0.
#[test]
fn a_capture_scope_systemd_oomd_marked_is_no_pass() {
    const FIXTURE: &str = "FG_TEST_CAPTURE_SCOPE_OOMD";
    if std::env::var_os(FIXTURE).is_some() {
        assert_marked_capture_is_no_pass();
        return;
    }
    assert_not_skipped(&rerun_leased(
        "a_capture_scope_systemd_oomd_marked_is_no_pass",
        FIXTURE,
    ));
}

fn assert_marked_capture_is_no_pass() {
    // The payload names its scope, waits for the stand-in for systemd-oomd to mark it, and exits 0.
    const SCRIPT: &str = r#"cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)
case "$cg" in *.scope) ;; *) echo unscoped; exit 0 ;; esac
echo "$cg" > "$1.tmp" && mv "$1.tmp" "$1"
while [ ! -e "$2" ]; do sleep 0.01; done
exit 0"#;
    let root = tempfile::tempdir().expect("fixture");
    let (named, go) = (root.path().join("scope"), root.path().join("go"));
    let oomd = {
        let (named, go) = (named.clone(), go.clone());
        std::thread::spawn(move || {
            let end = std::time::Instant::now() + HUNG;
            while std::time::Instant::now() < end {
                if let Ok(scope) = std::fs::read_to_string(&named) {
                    rustix::fs::setxattr(
                        scope.trim(),
                        "user.oomd_kill",
                        b"1",
                        rustix::fs::XattrFlags::empty(),
                    )
                    .expect("mark the capture's scope");
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = std::fs::write(&go, "");
        })
    };
    let session = Session::new().expect("a capture session");
    let result = session.run(
        Command::new("sh")
            .args(["-c", SCRIPT, "fixture"])
            .arg(&named)
            .arg(&go),
        Duration::from_secs(60),
        4096,
    );
    let _ = std::fs::write(&go, "");
    oomd.join().expect("the oomd stand-in");
    if matches!(&result, Ok(out) if out.stdout.contains("unscoped")) {
        eprintln!("skipped: no user manager gives the capture a scope");
        return;
    }
    assert!(
        matches!(&result, Err(Failed::Incomplete(why)) if why.contains("for memory")),
        "{result:?}"
    );
}

#[test]
fn an_older_manager_leaves_no_runner_slice_or_claim() {
    const FIXTURE: &str = "FG_TEST_MANAGER_WITHOUT_CGROUP_ID";
    if let Some(root) = std::env::var_os(FIXTURE) {
        assert_refusal(Path::new(&root));
        return;
    }

    let fixture = tempfile::tempdir().expect("older user manager fixture");
    let root = fixture.path();
    let bus = FakeSystemd::start(vec![
        // An older manager has no ControlGroupId property in the reply.
        Rule::reads()
            .and(|call| call.path == "/org/freedesktop/systemd1/unit/_2d_2eslice")
            .answer(Answer::Properties(Vec::new())),
        Rule::any().answer(Answer::error(
            "org.freedesktop.DBus.Error.AccessDenied",
            "an older manager gets no other call",
        )),
    ])
    .expect("fake systemd bus");

    let name = "an_older_manager_leaves_no_runner_slice_or_claim";
    let mut fixture = rerun::again(module_path!(), name);
    bus.point(&mut fixture).env("PATH", root).env(FIXTURE, root);
    let out = leased_output(&mut fixture).expect("run the fixture with its own manager clients");
    rerun::passed(&out, "an older manager");
    let calls = bus.calls();
    assert_eq!(calls.len(), 6, "probe once per guarded attempt: {calls:?}");
    assert!(calls.iter().all(|call| call.reads()), "{calls:?}");
}

/// Runs a fixture child under the shared child lease, because a fallback capture in a concurrent
/// test owns every child of this process and may reap or kill one it did not start.
fn leased_output(command: &mut Command) -> std::io::Result<std::process::Output> {
    tree::with_parallel_children(|| command.output()).map_err(std::io::Error::other)?
}

/// Runs test `name` again with the variable `fixture` set, and returns what it wrote to stderr.
#[track_caller]
fn rerun_leased(name: &str, fixture: &str) -> String {
    let mut worker = rerun::again(module_path!(), name);
    let output = leased_output(worker.env(fixture, "1")).expect("run the capture fixture");
    rerun::passed(&output, name)
}

#[track_caller]
fn assert_not_skipped(stderr: &str) {
    assert!(
        !(crate::isolation::systemd::cgroup::manager::available() && stderr.contains("skipped")),
        "a host with a user manager runs the fixture: {stderr}"
    );
}

fn assert_refusal(root: &Path) {
    let dir = root.join("scratch");
    std::fs::create_dir(&dir).expect("private scratch root");
    for attempt in 0..2 {
        let id = format!("old-manager-{}-{attempt}", std::process::id());
        let scratch = Scratch::for_test(&dir, &id);
        let deadline = crate::isolation::systemd::client::default_deadline();
        let required = scope::RunSlice::start_until(&id, None, deadline, |claim| {
            scratch.record_slice(claim).map_err(|d| d.cause)
        });
        assert!(
            matches!(
                required,
                Err(scope::StartFailure::Unsubmitted(why)) if why.contains("systemd 251 or newer")
            ),
            "required guard must refuse before submission"
        );
        assert!(
            !scratch.path().join("scope").exists(),
            "no required-guard claim"
        );

        let leased = guarded_slice(&id, &scratch, Placement::Leased(Some(root)));
        assert!(
            matches!(leased, Err(Failed::Start(why)) if why.contains("systemd 251 or newer")),
            "a capture with an enclosing slice must use it or refuse"
        );
        assert_no_swap_fallback(&id, &scratch, Placement::Independent);
        assert_no_swap_fallback(&id, &scratch, Placement::Leased(None));
        assert!(!scratch.path().join("scope").exists(), "no capture claim");
        drop(scratch);
        assert!(!dir.join(id).exists(), "no retained scratch");
    }
}

fn assert_no_swap_fallback(id: &str, scratch: &Scratch, placement: Placement<'_>) {
    let fallback = guarded_slice(id, scratch, placement);
    match guard::verify_no_swap() {
        Ok(_) => assert!(
            matches!(fallback, Ok(None)),
            "capture uses the no-swap fallback"
        ),
        Err(expected) => assert!(
            matches!(fallback, Err(Failed::Start(why)) if why == expected.cause),
            "capture refuses when no swap cannot be proved"
        ),
    }
}

#[test]
fn a_direct_capture_timeout_leaves_an_unrelated_group_member_alive() {
    const ROOT: &str = "FG_TEST_DIRECT_CAPTURE_GROUP";
    if let Some(root) = std::env::var_os(ROOT) {
        return time_out_direct_capture(Path::new(&root));
    }
    let fixture = tempfile::tempdir().expect("capture fixture");
    tree::with_parallel_children(|| {
        let name = "a_direct_capture_timeout_leaves_an_unrelated_group_member_alive";
        let worker = rerun::again(module_path!(), name)
            .env(ROOT, fixture.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("capture worker");
        let leader = wait_for_pid(&fixture.path().join("leader"));
        let descendant = wait_for_pid(&fixture.path().join("descendant"));
        let mut unrelated = Command::new("sleep")
            .arg("30")
            .process_group(leader)
            .spawn()
            .expect("fixture sibling in the producer's group");
        let output = worker.wait_with_output().unwrap();
        let survived = unrelated.try_wait().unwrap().is_none();
        let _ = crate::isolation::systemd::client::signal_child(
            &unrelated,
            rustix::process::Signal::KILL,
        );
        let _ = unrelated.wait();
        rerun::passed(&output, "the timed-out capture");
        assert!(survived, "the unrelated fixture sibling must survive");
        assert!(!Path::new("/proc").join(descendant.to_string()).exists());
    })
    .unwrap();
}

fn time_out_direct_capture(root: &Path) {
    let session = Session::under(None, |_| Ok(())).unwrap();
    let mut command = Command::new("sh");
    command.current_dir(root).args([
        "-c",
        "sleep 30 & printf '%s\\n' \"$!\" > descendant; printf '%s\\n' \"$$\" > leader; wait",
    ]);
    let result = session.run(&command, Duration::from_secs(4), 4096);
    assert!(matches!(result, Err(Failed::Timeout(_))), "{result:?}");
}

fn wait_for_pid(path: &Path) -> i32 {
    let mut pid = None;
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(7), || {
            pid = std::fs::read_to_string(path)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            pid.is_some()
        }),
        "missing pid from {}",
        path.display()
    );
    pid.unwrap()
}

/// A scratch folder for the retirement-proof tests, and a way to leave a group record in it.
fn proof_scratch(root: &std::path::Path) -> Scratch {
    Scratch::for_test(root, "proof")
}

fn record(scratch: &Scratch, pid: i32) {
    std::fs::write(scratch.path().join(format!("group-{pid}")), b"").expect("record");
}

/// The retirement proof is never given when retirement could not tell, or failed before it showed
/// anything.
#[test]
fn the_retirement_proof_is_set_only_after_the_tree_is_shown_gone() {
    let root = tempfile::tempdir().expect("temp");
    let scratch = proof_scratch(root.path());
    record(&scratch, 1);
    let (proof, unknown) = settle(&scratch, 1, || {
        Ok((Retire::Unknown, Some("the census could not be read".into())))
    });
    assert!(
        matches!(unknown, Err(Failed::Incomplete(ref why)) if why.contains("census")),
        "{unknown:?}"
    );
    assert_eq!(
        proof,
        Retired::Unproved,
        "an unknown retirement proved nothing"
    );
    assert!(scratch.retained(), "an unproved tree keeps its scratch");

    let (proof, before) = settle(&scratch, 2, || {
        Err(Failed::Incomplete("the leader could not be reaped".into()))
    });
    assert!(matches!(before, Err(Failed::Incomplete(_))), "{before:?}");
    assert_eq!(
        proof,
        Retired::Unproved,
        "a fault before retirement proved nothing"
    );
}

/// A tree shown gone keeps its proof even when a fault follows it.
#[test]
fn a_fault_after_the_tree_is_shown_gone_keeps_the_proof() {
    let root = tempfile::tempdir().expect("temp");
    let scratch = proof_scratch(root.path());
    for retired in [Retire::Clean, Retire::Killed] {
        record(&scratch, 3);
        let (proof, after) = settle(&scratch, 3, || {
            Ok((retired, Some("a stream was not read".into())))
        });
        assert!(matches!(after, Err(Failed::Incomplete(_))), "{after:?}");
        assert_eq!(
            proof,
            Retired::Proved,
            "{retired:?}: a fault after the proof keeps it"
        );
        // No record is left to remove, so this fault too comes after the proof.
        let (proof, missing) = settle(&scratch, 3, || Ok((retired, None)));
        assert!(matches!(missing, Err(Failed::Incomplete(_))), "{missing:?}");
        assert_eq!(
            proof,
            Retired::Proved,
            "{retired:?}: a missing record comes after the proof"
        );
    }
}

#[test]
fn resource_recovery_scope_is_capped_and_refuses_an_unprovable_limit() {
    let bytes = 128 << 20;
    let session = Session::new().unwrap();
    assert!(session.cap_recovery(0).is_err());
    session.cap_recovery(bytes).unwrap();
    let root = session.capture_root().unwrap();
    assert!(crate::isolation::systemd::lease::verify_memory_cap(root, bytes).is_ok());
}
