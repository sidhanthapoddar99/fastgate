//! The launcher as the run's supervisor: it keeps the floor and ends the tree for the run's whole
//! life, whether or not the program that started it is still there; a run's command starts once;
//! and no lease descriptor reaches the command or any other program.

use super::{held, helper, id, serial};
use fast_gate_queue::machine::procs;
use fast_gate_queue::{Class, Ended, Launch, TreeState, Wait};
use helper::{Mode, await_file, spawn_env};
use std::path::Path;
use std::time::{Duration, Instant};

/// Waits for `file` to hold a whole line with a process ID, and returns it.
fn await_line(file: &Path) -> u32 {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if let Some(pid) = text.strip_suffix('\n').and_then(|t| t.parse().ok()) {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} never held a process ID", file.display());
}

/// Waits up to 15 s for `run`'s tree to be `want`.
fn await_tree(q: &fast_gate_queue::Queue, run: &str, want: TreeState) -> bool {
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        if q.store.tree(&id(run)).expect("an answer") == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn floor_after_the_starter_is_gone(plain: bool) {
    let dir = tempfile::tempdir().expect("temp");
    let meminfo = dir.path().join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("32 GiB free");
    let q = helper::queue(dir.path());
    let mut holder = helper::descendant(dir.path(), 2, plain);
    let proof = holder.gate.ready();
    assert_eq!(holder.starter.code(), Some(0), "the starter is gone");
    assert_eq!(q.store.tree(&id("h")).expect("tree"), TreeState::Running);
    std::fs::write(&meminfo, "MemAvailable: 524288 kB\n").expect("512 MiB free, below 1 GiB");
    let expected = if plain {
        TreeState::Exited
    } else {
        TreeState::Unknown
    };
    assert!(
        await_tree(&q, "h", expected),
        "plain {plain}: the launcher ended the payload with no starter left"
    );
    assert!(
        procs::exited_within(&proof.payload, Duration::from_secs(1)) == Ok(true),
        "plain {plain}: the command is gone"
    );
    if !plain {
        let next = helper::request("after-retirement", "q", Class::Suite, 1);
        let _lease = q
            .admit(next, Wait::No, &mut |_| {})
            .expect("another run fits");
        assert!(
            await_tree(&q, "h", TreeState::Exited),
            "the cleaner removed the slice"
        );
    }
}

#[test]
fn the_floor_is_kept_after_the_starter_is_gone() {
    let _one = serial();
    floor_after_the_starter_is_gone(false);
}

#[test]
fn the_floor_is_kept_after_the_starter_is_gone_without_systemd() {
    let _one = serial();
    floor_after_the_starter_is_gone(true);
}

#[test]
fn a_runs_command_starts_once() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("once", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("a lease");
    let Launch::Started(s) = lease.launch(&["true".into()], |_| {}).expect("launch") else {
        panic!("no cancel was asked for");
    };
    s.wait().expect("ends");
    let again = lease.launch(&["true".into()], |_| {});
    let d = again.expect_err("an ended run does not start again");
    assert!(d.cause.contains("not launched again"), "{}", d.cause);
}

#[test]
fn a_launcher_cannot_start_the_command_after_its_registration_has_been_reclaimed() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = helper::queue(root);
    q.scopes = false;
    let launcher = q.launcher.take().expect("test launcher");
    let mut delayed: Vec<std::ffi::OsString> = [
        "sh",
        "-c",
        r#"echo ready > attaching; while [ ! -f resume ]; do sleep 0.01; done; exec "$@""#,
        "delayed-launcher",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    delayed.extend(launcher);
    q.launcher = Some(delayed);
    let req = || helper::request("again", "p", Class::Suite, 1);
    let mut old = q
        .admit(req(), Wait::No, &mut |_| {})
        .expect("first registration");
    let command = ["sh".into(), "-c".into(), "echo ran > ran".into()];
    let Launch::Started(pending) = old
        .launch(&command, |cmd| {
            cmd.current_dir(root);
        })
        .expect("spawn pending launcher")
    else {
        panic!("unexpected cancellation");
    };
    await_file(root, "attaching");
    old.release().expect("release the first lease lock");
    let successor = q.admit(req(), Wait::No, &mut |_| {});
    std::fs::write(root.join("resume"), "").expect("let the launcher finish");
    let answer = pending.wait();
    let _new = successor.expect("the unattached launch cannot retain a dead registration");
    assert!(
        answer.is_err(),
        "it cannot update its successor: {answer:?}"
    );
    assert!(!root.join("ran").exists(), "the old command never started");
    let record = q
        .store
        .launch_record(&id("again"))
        .expect("record")
        .expect("successor");
    assert_eq!(record.stage, fast_gate_queue::store::Stage::Admitted);
}

fn blocked_launch(
    root: &std::path::Path,
    cap: Duration,
) -> (
    fast_gate_queue::Lease,
    fast_gate_queue::Started,
    std::path::PathBuf,
) {
    use fast_gate_queue::launch::StartWait;

    let mut queue = helper::queue(root);
    queue.scopes = false;
    queue.meminfo = root.join("meminfo");
    std::fs::write(&queue.meminfo, "MemAvailable: 524288 kB\n").expect("below the floor");
    let request = helper::request("memory-gate", "p", Class::Suite, 1);
    let mut lease = queue.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let Launch::Started(launch) = lease
        .launch_with_memory_wait(
            &["touch".into(), "started".into()],
            StartWait::For(cap),
            |cmd| {
                cmd.current_dir(root);
            },
        )
        .expect("launch the supervisor")
    else {
        panic!("unexpected cancellation");
    };
    let record = queue
        .store
        .launch_record(lease.run())
        .expect("read")
        .expect("record");
    let receipt = queue
        .store
        .root()
        .join("launch")
        .join(record.ack.expect("receipt"));
    (lease, *launch, receipt)
}

#[test]
fn an_admitted_launch_waits_for_memory_and_starts_once_room_returns() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let (_lease, launch, receipt) = blocked_launch(root, Duration::from_secs(10));
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while !std::fs::read_to_string(&receipt).is_ok_and(|s| s.lines().any(|l| l == "waiting-memory"))
    {
        assert!(
            std::time::Instant::now() < limit,
            "the launcher did not report the memory wait"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!root.join("started").exists());
    let recovered = root.join("recovered");
    std::fs::write(&recovered, "MemAvailable: 67108864 kB\n").expect("healthy reading");
    std::fs::rename(recovered, root.join("meminfo")).expect("publish the reading");
    let finished = launch.wait().expect("finished");
    assert!(matches!(finished.ended, Ended::Exited(s) if s.success()));
    assert!(root.join("started").is_file());
}

#[test]
fn an_admitted_launch_still_below_its_reserve_at_the_deadline_never_starts() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let (_lease, launch, _) = blocked_launch(dir.path(), Duration::from_millis(200));
    let finished = launch.wait().expect("finished");
    let Ended::NotRun(why) = finished.ended else {
        panic!("an expired memory wait cannot run");
    };
    assert!(
        why.contains("deadline expired") && why.contains("below the reserve"),
        "{why}"
    );
    assert!(!dir.path().join("started").exists());
}

#[test]
fn an_unrepresentable_finite_deadline_is_refused_after_grant_before_any_worker_starts() {
    use fast_gate_queue::launch::StartWait;

    let _one = serial();
    let dir = tempfile::tempdir().expect("fixture");
    let root = dir.path();
    let queue = unscoped_healthy(root);
    let request = helper::request("long-finite", "p", Class::Suite, 1);
    let mut lease = queue.admit(request, Wait::No, &mut |_| {}).expect("lease");
    std::fs::write(&queue.meminfo, "MemAvailable: 0 kB\n").expect("unsafe reading");
    let error = lease
        .launch_with_memory_wait(
            &["touch".into(), "ran".into()],
            StartWait::For(Duration::MAX),
            |_| panic!("refuse before the launcher is set up"),
        )
        .expect_err("an impossible finite deadline is never an unlimited wait");
    assert_eq!(error.exit_code(), 3);
    assert!(error.cause.contains("too large"), "{error}");
    assert!(!root.join("ran").exists());
    assert!(
        queue
            .store
            .launch_record(lease.run())
            .expect("record")
            .expect("admitted")
            .ack
            .is_none()
    );
}

#[test]
fn a_group_is_supervised_after_its_command_exits() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let mut q = helper::queue(dir.path());
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("group", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("the group");
    let command = [
        "sh".into(),
        "-c".into(),
        r#"sh -c 'trap "" TERM; while :; do sleep 1; done' & echo $! > descendant"#.into(),
    ];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.current_dir(dir.path());
        })
        .expect("launch")
    else {
        panic!("unexpected cancellation");
    };
    let pid = await_line(&dir.path().join("descendant"));
    let finished = started.wait().expect("group is gone");
    assert!(finished.left >= 1, "the remaining processes were counted");
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        assert!(
            stat.rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with("Z "))
        );
    }
}

#[test]
fn fallback_cleans_detached_descendants() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = helper::queue(root);
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("detached", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let (argv, vars) = helper::helper_command(root, Mode::Detached, "inner", "p", Class::Suite, 1);
    let Launch::Started(started) = lease
        .launch(&argv, |cmd| {
            cmd.envs(vars);
        })
        .expect("launch")
    else {
        panic!("unexpected cancellation");
    };
    let _detached = await_line(&root.join("detached-pid"));
    let finished = started.wait().expect("the fallback completes");
    assert_eq!(finished.left, 1, "the subreaper found the separate session");
}

#[test]
fn an_interrupted_command_can_never_pass_even_if_it_exits_zero() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let mut q = helper::queue(dir.path());
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("interrupted", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let command = [
        "sh".into(),
        "-c".into(),
        "trap 'exit 0' TERM; echo ready > ready; while :; do sleep 1; done".into(),
    ];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.current_dir(dir.path());
        })
        .expect("start")
    else {
        panic!("unexpected cancellation");
    };
    await_file(dir.path(), "ready");
    let pid = started.pid();
    let sent = procs::signal_pinned(pid, procs::start_of(pid).expect("launcher identity"));
    assert_eq!(sent, Ok(true));
    let ended = started.wait().expect("result").ended;
    assert!(matches!(ended, fast_gate_queue::Ended::Cancelled(Some(s)) if s.success()));
}

#[test]
fn a_cancel_after_finished_launcher_does_not_rewrite_success() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let mut q = helper::queue(dir.path());
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("done", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let Launch::Started(started) = lease.launch(&["true".into()], |_| {}).expect("start") else {
        panic!("unexpected cancellation");
    };
    let pid = procs::pin(started.pid()).expect("pin launcher");
    assert_eq!(
        procs::exited_within(&pid, Duration::from_secs(10)),
        Ok(true)
    );
    let cancelled = q.cancel(lease.run()).expect("the lease is still held");
    assert_eq!(cancelled.reached, fast_gate_queue::Reached::Ended);
    assert!(matches!(
        started.wait().expect("result").ended,
        fast_gate_queue::Ended::Exited(status) if status.success()
    ));
}

#[test]
fn a_legacy_ended_group_with_live_members_can_still_be_cancelled() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = unscoped_healthy(dir.path());
    let mut lease = q
        .admit(
            helper::request("legacy", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let Launch::Started(started) = lease
        .launch(&["sleep".into(), "60".into()], |_| {})
        .expect("start")
    else {
        panic!("unexpected cancellation");
    };
    helper::command_pid(&started);
    let path = q.store.lease_path(lease.run()).with_extension("run");
    let a = q.store.admission().expect("lock");
    let mut record = q
        .store
        .launch_record(lease.run())
        .expect("read")
        .expect("exists");
    record.stage = fast_gate_queue::store::Stage::Ended;
    std::fs::write(&path, serde_json::to_vec(&record).expect("JSON")).expect("legacy sidecar");
    a.release().expect("release admission");
    let cancellation = q.cancel(lease.run());
    let ended = started.wait().expect("ends");
    assert!(matches!(
        cancellation.expect("cancel").reached,
        fast_gate_queue::Reached::Group { .. }
    ));
    assert!(matches!(ended.ended, fast_gate_queue::Ended::Cancelled(_)));
}

/// Check a live fixture process whose exec has already completed.
fn has_open(pid: u32, file: &Path) -> bool {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("live fixture process")
        .map(|fd| fd.expect("descriptor directory entry"))
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == file))
}

#[test]
fn no_lease_descriptor_reaches_the_command_or_a_program_started_beside_it() {
    use std::process::{Command, Stdio};
    use std::sync::mpsc::sync_channel;

    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("fd", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("a lease");
    let lease_path = q.store.lease_path(&id("fd")).canonicalize().expect("lease");
    let (gate, input) = held::Gate::new();
    let command = ["/bin/bash".into(), "-c".into(), held::hold_script().into()];
    // Launch one peer during command setup. Dropping the sender also ends the peer's wait
    // when launch fails before setup.
    let (launch, peer) = std::thread::scope(|scope| {
        let (begin, ready) = sync_channel(0);
        let peer = scope.spawn(move || {
            ready.recv().ok()?;
            Some(helper::Kid(
                Command::new("sh")
                    .args(["-c", "IFS= read -r line || :"])
                    .stdin(Stdio::piped())
                    .spawn()
                    .expect("peer exec"),
            ))
        });
        let launch = lease.launch(&command, |cmd| {
            cmd.stdin(input);
            begin.send(()).expect("start peer");
        });
        drop(begin);
        let Launch::Started(started) = launch.expect("launch") else {
            panic!("no cancel was asked for");
        };
        (
            helper::HeldLaunch::new(started, gate),
            peer.join().expect("peer launcher"),
        )
    });
    let mut launch = launch;
    let peer = peer.expect("the launch reached setup");
    let payload = launch.gate.ready().payload_pid;
    let payload_has_lease = has_open(payload, &lease_path);
    let peer_has_lease = has_open(peer.0.id(), &lease_path);
    launch.gate.release();
    launch.wait().expect("ends");
    assert!(!payload_has_lease, "the payload holds the lease");
    assert!(!peer_has_lease, "the peer holds the lease");
}

#[test]
fn a_cancel_reaches_every_process_in_the_runs_slice() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("wide", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("a lease");
    let marker = dir.path().join("second");
    // One of the command's processes moves itself out of the command's scope into a cgroup of
    // its own in the run's slice, then waits; the command waits too.
    let script = format!(
        r#"d=/sys/fs/cgroup$(dirname "$(cut -d: -f3 /proc/self/cgroup)")/extra; mkdir "$d" && (echo 0 > "$d/cgroup.procs" && echo $(sh -c 'echo $PPID') > {m}; exec sleep 600) & exec sleep 600"#,
        m = marker.display()
    );
    let Launch::Started(s) = lease
        .launch(&["sh".into(), "-c".into(), script.into()], |_| {})
        .expect("launch")
    else {
        panic!("no cancel was asked for");
    };
    let second = await_line(&marker);
    let reached = q.cancel(&id("wide")).expect("cancelled");
    assert!(
        matches!(reached.reached, fast_gate_queue::Reached::Scope { .. }),
        "{reached:?}"
    );
    let finished = s.wait().expect("ends");
    assert!(
        matches!(finished.ended, fast_gate_queue::Ended::Cancelled(_)),
        "{:?}",
        finished.ended
    );
    assert!(
        procs::start_of(second).is_none(),
        "the process outside the scope ended too"
    );
    // The cgroup the test made is not systemd's to remove.
    let record = q
        .store
        .launch_record(&id("wide"))
        .expect("reads")
        .expect("a record");
    let slice = record.slice_dir.expect("a slice");
    let _ = std::fs::remove_dir(slice.join("extra"));
    let _ = std::fs::remove_dir(&slice);
}

fn cancel_at_handoff(by_project: bool) {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = helper::queue(root);
    q.scopes = false;
    let launcher = q.launcher.take().expect("test launcher");
    let mut delayed: Vec<std::ffi::OsString> = [
        "sh",
        "-c",
        r#"echo ready > attaching; while [ ! -f resume ]; do sleep 0.01; done; exec "$@""#,
        "delayed-launcher",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    delayed.extend(launcher);
    q.launcher = Some(delayed);
    let mut lease = q
        .admit(
            helper::request("racing", "race-project", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let command = ["touch".into(), root.join("ran").into_os_string()];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.current_dir(root);
        })
        .expect("starts the launcher")
    else {
        panic!("unexpected cancellation")
    };
    await_file(root, "attaching");
    let reached = if by_project {
        q.cancel_project("race-project")
            .expect("cancel project")
            .remove(0)
            .reached
    } else {
        q.cancel(lease.run()).expect("cancel run").reached
    };
    std::fs::write(root.join("resume"), "").expect("release handoff");
    assert_eq!(reached, fast_gate_queue::Reached::BeforeLaunch);
    assert!(matches!(
        started.wait().expect("result").ended,
        fast_gate_queue::Ended::Cancelled(None)
    ));
    assert!(!root.join("ran").exists());
}

#[test]
fn a_run_cancel_that_wins_the_final_handoff_prevents_the_payload() {
    cancel_at_handoff(false);
}

#[test]
fn a_project_cancel_that_wins_the_final_handoff_reports_before_launch() {
    cancel_at_handoff(true);
}

fn cancel_during_payload_authorization(by_project: bool) {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = helper::queue(root);
    q.scopes = false;
    let launcher = q.launcher.take().expect("test launcher");
    let delayed = [
        "sh",
        "-c",
        r#"for arg in "$@"; do
               if [ "$arg" = --fastgate-payload ]; then
                   : > at-payload
                   while [ ! -f resume ]; do sleep 0.01; done
                   break
               fi
           done
           exec "$@""#,
        "delayed-payload",
    ];
    q.launcher = Some(
        delayed
            .into_iter()
            .map(Into::into)
            .chain(launcher)
            .collect(),
    );
    let run = if by_project {
        "racing-project"
    } else {
        "racing-run"
    };
    let mut lease = q
        .admit(
            helper::request(run, "race-project", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let command = ["sleep".into(), "60".into()];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.current_dir(root);
        })
        .expect("launcher spawned")
    else {
        panic!("unexpected cancellation");
    };

    // Being placed does not authorize the payload. A cancel can commit while the gate
    // waits for its peer. The final check must then refuse the payload.
    await_file(root, "at-payload");
    let record = q
        .store
        .launch_record(lease.run())
        .expect("read record")
        .expect("record");
    let reached = if by_project {
        q.cancel_project("race-project")
            .expect("cancel project")
            .remove(0)
            .reached
    } else {
        q.cancel(lease.run()).expect("cancel run").reached
    };
    std::fs::write(root.join("resume"), "").expect("release payload");
    let finished = started.wait().expect("result");
    assert_eq!(record.stage, fast_gate_queue::store::Stage::Launching);
    assert!(record.group.is_none());
    assert_eq!(reached, fast_gate_queue::Reached::BeforeLaunch);
    assert!(matches!(
        finished.ended,
        fast_gate_queue::Ended::Cancelled(None)
    ));
}

#[test]
fn a_run_cancel_during_payload_placement_prevents_the_start() {
    cancel_during_payload_authorization(false);
}

#[test]
fn a_project_cancel_during_payload_placement_prevents_the_start() {
    cancel_during_payload_authorization(true);
}

#[test]
fn a_cancel_during_leftover_cleanup_cannot_report_success() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let mut q = helper::queue(dir.path());
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("left", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(dir.path().join("armed"))
            .status()
            .expect("make trap-readiness pipe")
            .success()
    );
    let command = [
        "sh".into(),
        "-c".into(),
        r#"(
    trap 'trap "" TERM; echo cleaning > cleaning; while [ ! -e release-cleanup ]; do sleep 0.02; done; exit 0' TERM
    printf 'armed\n' > armed
    while :; do sleep infinity; done
) &
IFS= read -r ready < armed
[ "$ready" = armed ]"#
            .into(),
    ];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.current_dir(dir.path());
        })
        .expect("launch")
    else {
        panic!("unexpected cancel")
    };
    await_file(dir.path(), "cleaning");
    assert!(matches!(
        q.cancel(lease.run()).expect("reached").reached,
        fast_gate_queue::Reached::Group { .. }
    ));
    std::fs::write(dir.path().join("release-cleanup"), "").expect("release the leftover");
    let result = started.wait().expect("result");
    assert!(
        matches!(result.ended, fast_gate_queue::Ended::Cancelled(Some(status)) if status.success())
    );
}

#[test]
fn a_populated_group_without_an_anchor_stays_charged_until_empty() {
    use std::os::unix::process::CommandExt;
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    let req = || helper::request("ambiguous", "p", Class::Suite, 6);
    let lease = q.admit(req(), Wait::No, &mut |_| {}).expect("lease");
    let mut leader = std::process::Command::new("sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .map(helper::Kid)
        .expect("leader");
    let leader_id = leader.0.id();
    // Reap both children ourselves. An exited orphan may still hold the group until
    // its adopter reaps it, even after its pidfd says it exited.
    let mut member = std::process::Command::new("sleep")
        .arg("60")
        .process_group(i32::try_from(leader_id).expect("group ID"))
        .spawn()
        .map(helper::Kid)
        .expect("member");
    let member_fd = procs::pin(member.0.id()).expect("member identity");
    let start = procs::start_of(leader_id).expect("identity");
    let path = q.store.lease_path(lease.run()).with_extension("run");
    let a = q.store.admission().expect("lock");
    let mut record = q
        .store
        .launch_record(lease.run())
        .expect("read")
        .expect("lease");
    record.stage = fast_gate_queue::store::Stage::Running;
    record.group = Some((leader_id, start));
    std::fs::write(path, serde_json::to_vec(&record).expect("serialize")).expect("record");
    a.release().expect("release admission");
    leader.0.kill().expect("leader exits");
    leader.0.wait().expect("leader reaped");
    let cancel = q
        .cancel(lease.run())
        .expect_err("the group has no verifiable member");
    let view = q.snapshot().expect("status");
    let alive = procs::exited_within(&member_fd, Duration::ZERO);
    member.0.kill().expect("member exits");
    member.0.wait().expect("member reaped");
    assert_eq!(
        alive,
        Ok(false),
        "cancel must leave an ambiguous group alone"
    );
    assert!(cancel.cause.contains("no recorded member"), "{cancel:?}");
    assert!(view.running[0].group_uncertainty.is_some());
    lease.release().expect("release the empty group lease lock");
    q.admit(req(), Wait::No, &mut |_| {})
        .expect("an empty group frees the grant");
}

#[test]
fn a_newly_available_manager_cannot_change_an_admitted_destination() {
    let _one = serial();
    let d = tempfile::tempdir().expect("temp");
    std::os::unix::fs::symlink("/bin/sleep", d.path().join("sleep")).expect("timer runs");
    let path = d.path().to_str().expect("path");
    let mut helper = spawn_env(
        d.path(),
        Mode::ManagerAppears,
        "fixed",
        "p",
        Class::Suite,
        1,
        &[("PATH", path)],
    );
    assert_eq!(helper.code(), Some(0));
}

#[test]
fn the_absolute_deadline_bounds_the_launchers_first_admission_lock() {
    use fast_gate_queue::launch::StartWait;

    let _one = serial();
    let dir = tempfile::tempdir().expect("fixture");
    let root = dir.path();
    let queue = unscoped_healthy(root);
    let request = helper::request("late-first-lock", "p", Class::Suite, 1);
    let mut lease = queue.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let mut lock = None;
    let Launch::Started(launch) = lease
        .launch_with_memory_wait(
            &["touch".into(), "ran".into()],
            StartWait::For(Duration::from_secs(1)),
            |cmd| {
                lock = Some(
                    queue
                        .store
                        .admission()
                        .expect("hold the launcher's admission lock"),
                );
                cmd.current_dir(root);
            },
        )
        .expect("staged")
    else {
        panic!("unexpected cancellation")
    };
    let receipt = receipt_for(&queue, &lease);
    await_receipt(&receipt, |line| {
        line.starts_with("failed ") && line.contains("deadline expired")
    });
    assert!(!root.join("ran").exists());
    lock.expect("held").release().expect("releasable");
    assert!(matches!(
        launch.wait().expect("wait").ended,
        Ended::NotRun(_)
    ));
}

#[test]
fn pressure_that_rises_during_gate_placement_blocks_the_payload() {
    use fast_gate_queue::launch::StartWait;

    let _one = serial();
    let dir = tempfile::tempdir().expect("fixture");
    let root = dir.path();
    let queue = unscoped_healthy(root);
    let request = helper::request("recheck-handoff", "p", Class::Suite, 1);
    let mut lease = queue.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let Launch::Started(launch) = lease
        .launch_with_memory_wait(
            &["touch".into(), "ran".into()],
            StartWait::For(Duration::from_secs(10)),
            |cmd| {
                cmd.current_dir(root)
                    .env("FGQ_LOWER_MEMORY_AT_HANDOFF", &queue.meminfo);
            },
        )
        .expect("staged")
    else {
        panic!("unexpected cancellation")
    };
    await_receipt(&receipt_for(&queue, &lease), |line| {
        line == "waiting-memory"
    });
    assert!(!root.join("ran").exists());
    let next = queue.meminfo.with_extension("healthy");
    std::fs::write(&next, "MemAvailable: 67108864 kB\n").expect("healthy reading");
    std::fs::rename(next, &queue.meminfo).expect("publish recovered memory");
    assert!(matches!(launch.wait().expect("wait").ended, Ended::Exited(s) if s.success()));
    assert!(root.join("ran").is_file());
}

fn unscoped_healthy(root: &std::path::Path) -> fast_gate_queue::Queue {
    let mut queue = helper::queue(root);
    queue.scopes = false;
    queue.meminfo = root.join("meminfo");
    std::fs::write(&queue.meminfo, "MemAvailable: 67108864 kB\n").expect("memory fixture");
    queue
}

fn receipt_for(
    queue: &fast_gate_queue::Queue,
    lease: &fast_gate_queue::Lease,
) -> std::path::PathBuf {
    let record = queue
        .store
        .launch_record(lease.run())
        .expect("read")
        .expect("record");
    queue
        .store
        .root()
        .join("launch")
        .join(record.ack.expect("receipt"))
}

pub(super) fn await_receipt(path: &std::path::Path, test: impl Fn(&str) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.lines().any(&test) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing receipt state: {text}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_uncapped_memory_wait_ends_when_its_starter_dies() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("fixture");
    let root = dir.path();
    std::fs::write(root.join("meminfo"), "MemAvailable: 524288 kB\n").expect("below the floor");
    let queue = helper::queue(root);
    let mut starter = super::spawn(
        root,
        super::Mode::WaitMemory,
        "abandoned",
        "p",
        Class::Suite,
        1,
    );
    let receipt = queue.store.root().join("launch");
    let limit = std::time::Instant::now() + Duration::from_secs(10);
    let receipt = loop {
        if let Some(found) = std::fs::read_dir(&receipt)
            .expect("launch folder")
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("abandoned+")
            })
        {
            break found.path();
        }
        assert!(
            std::time::Instant::now() < limit,
            "launcher did not reserve its receipt"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    await_receipt(&receipt, |line| line == "waiting-memory");
    super::kill9(&mut starter);
    await_receipt(&receipt, |line| {
        line.contains("the starter no longer holds the lease")
    });
    assert!(!root.join("payload-started").exists());
    let path = queue.store.root().join("leases/abandoned.json");
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        use fast_gate_queue::store::Liveness;
        if matches!(
            queue.store.lease_liveness(&path),
            Liveness::Dead | Liveness::Gone
        ) {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "abandoned launcher kept its lease"
        );
        // The launch was still unattached. Drive recovery before expecting its grant back.
        queue.store.cleanup();
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_unwinding_fixture_reaps_its_direct_launcher() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("unwind", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let (gate, input) = held::Gate::new();
    let command = ["/bin/bash".into(), "-c".into(), held::hold_script().into()];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.stdin(input);
        })
        .expect("launch")
    else {
        panic!("unrequested cancel");
    };
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready().duplicate();
    let unwind = std::panic::catch_unwind(move || {
        let _guard = run;
        panic!("injected direct-launch assertion");
    });
    assert!(unwind.is_err());
    assert!(
        proof.exited(),
        "the owned launcher and payload must be gone"
    );
    let pid =
        rustix::process::Pid::from_raw(i32::try_from(proof.launcher_pid).expect("process id"))
            .expect("nonzero process id");
    assert!(
        matches!(
            rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG),
            Err(rustix::io::Errno::CHILD)
        ),
        "the direct launcher must already have been reaped"
    );
}

#[test]
fn an_unwinding_fixture_retires_its_descendant_after_the_starter_exits() {
    let _one = serial();
    for plain in [false, true] {
        let dir = tempfile::tempdir().expect("temp");
        let mut holder = helper::descendant(dir.path(), 2, plain);
        let proof = holder.gate.ready().duplicate();
        let slice = holder.slice.dir().map(Path::to_path_buf);
        assert_eq!(
            slice.is_none(),
            plain,
            "the fixture must use the requested containment"
        );
        if let Some(dir) = &slice {
            assert!(dir.try_exists().expect("inspect the live slice"));
        }
        assert_eq!(holder.starter.code(), Some(0));
        let unwind = std::panic::catch_unwind(move || {
            let _guard = holder;
            panic!("injected descendant assertion");
        });
        assert!(unwind.is_err());
        assert!(
            proof.exited(),
            "plain {plain}: owned launcher and payload must be gone"
        );
        if let Some(dir) = slice {
            assert!(!dir.try_exists().expect("inspect the retired slice"));
        }
    }
}
