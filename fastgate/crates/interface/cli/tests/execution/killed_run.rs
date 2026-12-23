//! Killing a `fastgate run` starter (single PID or process group) or its test owner on a private
//! queue must stop its test children promptly with no second fastgate run needed.

use crate::common::{Sample, commit};
use fastgate_base::process::{ExitWaiter, Identity};
use fastgate_queue::store::Store;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod left;

/// How long to wait for an end that must come. The child itself sleeps far longer than this.
const ARRIVES: Duration = Duration::from_secs(30);

const SLEEP_CONFIG: &str = r#"
[target.sleeper]
runner = "command"
command = ["sh", "-c", "trap '' TERM; printf '%s\\n' \"$$\" > child.pid.tmp && mv child.pid.tmp child.pid && exec sleep 600"]
budget = "30s"
timeout = "600s"

[target.quick]
runner = "command"
command = ["true"]
"#;

/// Cleans up any leftover sleeper process and private-queue slice if a test fails red or panics.
struct Cleanup {
    child: Option<Child>,
    child_group: bool,
    sleeper_pid: Option<u32>,
    queue_root: PathBuf,
}

impl Cleanup {
    fn new(queue_root: PathBuf) -> Self {
        Self {
            child: None,
            child_group: false,
            sleeper_pid: None,
            queue_root,
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if self.child_group {
                let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
            } else {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        if let Some(pid) = self.sleeper_pid.take()
            && let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw)
        {
            let _ = kill_process(raw, Signal::KILL);
        }
        if let Ok(store) = Store::at(&self.queue_root)
            && let Ok(scan) = store.scan()
        {
            for live in scan.leases {
                if let Ok(Some(record)) = store.launch_record(live.lease.run()) {
                    record.stop_verified_slice();
                }
            }
        }
    }
}

fn sleeper_sample() -> Sample {
    let sample = Sample::new();
    sample.write("fastgate.toml", &crate::common::bounded(SLEEP_CONFIG));
    commit(sample.dir.path(), "sleeper fixture");
    sample
}

/// Where a starter's answer goes, so a starter that ends before its child starts says why.
fn answer_file(sample: &Sample) -> Stdio {
    fs::File::create(answer_path(sample))
        .expect("the starter's answer file")
        .into()
}

fn answer_path(sample: &Sample) -> PathBuf {
    sample.home.path().join("starter-answer")
}

fn wait_for_pid(sample: &Sample, owner: &mut Child) -> Identity {
    let path = &sample.dir.path().join("child.pid");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return Identity::of(pid)
                .expect("read sleeper identity")
                .expect("sleeper is live when pid file appears");
        }
        if let Some(status) = owner.try_wait().expect("poll starter") {
            let answer = fs::read_to_string(answer_path(sample))
                .unwrap_or_else(|why| format!("no answer: {why}"));
            panic!("starter exited before child wrote pid file: {status}\n{answer}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {}", path.display());
}

fn assert_exits_within(who: &Identity, limit: Duration, label: &str) {
    let waiter = ExitWaiter::new(who).expect("pin target process");
    let gone = waiter
        .wait(Instant::now() + limit)
        .expect("wait for process exit");
    assert!(
        gone,
        "{label} (pid {}) was still running after {} ms",
        who.pid,
        limit.as_millis()
    );
}

#[test]
fn sigkilling_starter_stops_sleeping_test_child() {
    let sample = sleeper_sample();
    let mut guard = Cleanup::new(sample.runtime().join("fastgate/queue"));
    let mut cmd = sample.command();
    cmd.args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(answer_file(&sample))
        .stderr(Stdio::null());
    let mut starter = cmd.spawn().expect("spawn fastgate run");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);

    starter.kill().expect("SIGKILL starter");
    let _ = starter.wait();

    assert_exits_within(
        &sleeper,
        ARRIVES,
        "sleeping test child after starter SIGKILL",
    );
    // Verify the launcher's .ack receipt records a valid `retired owner gone` line (not bare `owner gone`).
    let launch_dir = sample.runtime().join("fastgate/queue/v5/launch");
    let ack = fs::read_dir(&launch_dir)
        .expect("read launch dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "ack"))
        .expect("launcher wrote an .ack receipt");
    let deadline = Instant::now() + ARRIVES;
    let mut text = String::new();
    while Instant::now() < deadline {
        text = fs::read_to_string(&ack).unwrap_or_default();
        if text.lines().any(|line| line.starts_with("end ")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        text.lines().any(|line| line == "retired owner gone"),
        "launcher .ack receipt must record `retired owner gone`, got:\n{text}"
    );
    guard.sleeper_pid = None;
    // What the starter handed its worker goes with the next run, and the receipt stays.
    let handed = || {
        let files = fs::read_dir(&launch_dir)
            .expect("read launch dir")
            .flatten();
        let mut names = files.map(|file| file.path());
        names.any(|name| name.extension().is_some_and(|ext| ext == "plan"))
    };
    assert!(handed(), "a killed starter leaves the file");
    let next = sample.command().args(["run", "quick"]).output();
    let next = next.expect("run the next one");
    assert!(next.status.success(), "{next:?}");
    assert!(!handed() && ack.exists(), "the next run takes it away");
}

#[test]
fn sigkilling_starter_process_group_stops_sleeping_test_child_within_a_second() {
    let sample = sleeper_sample();
    let mut guard = Cleanup::new(sample.runtime().join("fastgate/queue"));
    guard.child_group = true;
    let mut cmd = sample.command();
    cmd.args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(answer_file(&sample))
        .stderr(Stdio::null())
        .process_group(0);
    let mut starter = cmd.spawn().expect("spawn fastgate run in own pgid");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);

    let pgid = Pid::from_child(&starter);
    kill_process_group(pgid, Signal::KILL).expect("SIGKILL starter process group");
    let _ = starter.wait();

    assert_exits_within(&sleeper, ARRIVES, "sleeping test child after PGID SIGKILL");
    guard.sleeper_pid = None;
}

#[test]
fn dropping_sample_stops_leftover_private_queue_run_and_scopes() {
    let sample = sleeper_sample();
    let queue_root = sample.runtime().join("fastgate/queue");
    let mut guard = Cleanup::new(queue_root.clone());
    guard.child_group = true;
    let mut cmd = sample.command();
    cmd.args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(answer_file(&sample))
        .stderr(Stdio::null())
        .process_group(0);
    let mut starter = cmd.spawn().expect("spawn fastgate run");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);
    guard.child = Some(starter);

    // Dropping Sample simulates a test ending or panicking while a private-queue run is live.
    let slice_dir = Store::at(&queue_root)
        .ok()
        .and_then(|store| store.scan().ok())
        .and_then(|scan| scan.leases.into_iter().next())
        .and_then(|live| {
            Store::at(&queue_root)
                .ok()?
                .launch_record(live.lease.run())
                .ok()
                .flatten()
        })
        .and_then(|record| record.slice_dir);
    drop(sample);

    assert_exits_within(&sleeper, ARRIVES, "sleeping test child after Sample drop");
    if let Some(dir) = slice_dir {
        assert!(
            !dir.exists(),
            "Sample::drop must retire and unlink private-queue slice {}",
            dir.display()
        );
    }
    guard.sleeper_pid = None;
}

#[test]
fn sigkilling_private_queue_test_owner_stops_fastgate_and_its_child_within_a_second() {
    let sample = sleeper_sample();
    let mut guard = Cleanup::new(sample.runtime().join("fastgate/queue"));
    // Stand-in test runner process (`sleep 60`) whose (pid, birth) is passed via FG_TEST_OWNER.
    let mut test_owner = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn stand-in test owner");
    let owner_id = Identity::of(test_owner.id())
        .expect("read owner identity")
        .expect("owner is live");
    let encoded_owner = format!("{}:{}", owner_id.pid, owner_id.birth.number());

    // Spawn fastgate in its own PGID (like db_live::Starter), so killing test_owner does NOT
    // hit fastgate's PGID directly — fastgate must detect test_owner death on its own.
    let mut cmd = sample.command();
    cmd.env("FG_TEST_OWNER", &encoded_owner)
        .args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut starter = cmd.spawn().expect("spawn fastgate run");
    let starter_id = Identity::of(starter.id())
        .expect("read starter identity")
        .expect("starter is live");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);

    test_owner.kill().expect("SIGKILL stand-in test owner");
    let _ = test_owner.wait();

    assert_exits_within(
        &sleeper,
        ARRIVES,
        "sleeping test child after private-queue test owner SIGKILL",
    );
    assert_exits_within(
        &starter_id,
        ARRIVES,
        "fastgate starter after private-queue test owner SIGKILL",
    );
    let out = starter.wait_with_output().expect("collect starter output");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stdout.contains("FG8011") && !stderr.contains("FG8011"),
        "starter must parse the launcher receipt cleanly without FG8011:\nstdout={stdout}\nstderr={stderr}"
    );
    guard.sleeper_pid = None;
}

#[test]
fn sigkilling_starter_without_systemd_stops_sleeping_test_child_within_a_second() {
    let sample = sleeper_sample();
    let mut guard = Cleanup::new(sample.runtime().join("fastgate/queue"));
    // Provide a minimal PATH without `busctl` so fastgate selects the Linux
    // process-group fallback (Tree::Group) instead of user systemd scopes.
    let bin = tempfile::tempdir().expect("minimal PATH without systemd");
    for tool in ["sh", "bash", "git", "mv", "sleep"] {
        let src = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(tool))
            .find(|p| p.is_file())
            .unwrap_or_else(|| panic!("host tool `{tool}` on PATH"));
        std::os::unix::fs::symlink(src, bin.path().join(tool)).expect("link tool");
    }
    let no_bus = tempfile::tempdir().expect("no-bus runtime dir");
    let mut cmd = sample.command();
    cmd.env("FASTGATE_GUARD", "off")
        .env("PATH", bin.path())
        .env("XDG_RUNTIME_DIR", no_bus.path())
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/no-bus")
        .args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(answer_file(&sample))
        .stderr(Stdio::null());
    let mut starter = cmd.spawn().expect("spawn fastgate run without systemd");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);

    let store = Store::at(&sample.runtime().join("fastgate/queue")).expect("private queue store");
    let scan = store.scan().expect("scan private queue");
    let record = store
        .launch_record(scan.leases[0].lease.run())
        .expect("read launch record")
        .expect("active launch record");
    assert!(
        record.slice_dir.is_none(),
        "fallback test must run without a systemd slice"
    );

    starter.kill().expect("SIGKILL starter");
    let _ = starter.wait();

    assert_exits_within(
        &sleeper,
        ARRIVES,
        "sleeping test child after fallback starter SIGKILL",
    );
    guard.sleeper_pid = None;
}

#[test]
fn sigkilling_launcher_scope_stops_bound_runner_slice_via_binds_to() {
    let sample = Sample::new();
    // Normal sleeper (without ignoring SIGTERM) so systemd's BindsTo stop terminates it right
    // away without waiting for the scope's TimeoutStopSec=10s escalation.
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            r#"
[target.sleeper]
runner = "command"
command = ["sh", "-c", "printf '%s\\n' \"$$\" > child.pid.tmp && mv child.pid.tmp child.pid && exec sleep 600"]
budget = "30s"
timeout = "600s"
"#,
        ),
    );
    commit(sample.dir.path(), "binds-to sleeper");
    let queue_root = sample.runtime().join("fastgate/queue");
    let mut guard = Cleanup::new(queue_root.clone());
    let mut cmd = sample.command();
    cmd.args(["run", "sleeper", "--json"])
        .stdin(Stdio::null())
        .stdout(answer_file(&sample))
        .stderr(Stdio::null());
    let mut starter = cmd.spawn().expect("spawn fastgate run");
    let sleeper = wait_for_pid(&sample, &mut starter);
    guard.sleeper_pid = Some(sleeper.pid);

    let store = Store::at(&queue_root).expect("private queue store");
    let scan = store.scan().expect("scan private queue");
    let record = store
        .launch_record(scan.leases[0].lease.run())
        .expect("read launch record")
        .expect("active launch record");
    let Some(slice_dir) = record.slice_dir else {
        guard.child = Some(starter);
        return;
    };
    let scope_dir = fs::read_dir(&slice_dir)
        .expect("read lease slice dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".scope"))
        })
        .expect("launcher scope exists under lease slice");

    // Freeze starter first with SIGSTOP so it neither closes OwnerHold (which would trigger
    // OwnerGone) nor runs Started::settle, then SIGKILL every process in l*.scope and confirm
    // the scope empties. Only systemd's `BindsTo=<l*.scope>` on `app-q*-r*.slice` can stop sleeper.
    let scope_pids: Vec<u32> = fs::read_to_string(scope_dir.join("cgroup.procs"))
        .expect("read launcher scope cgroup.procs")
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect();
    assert!(
        !scope_pids.is_empty(),
        "launcher scope holds live processes"
    );
    kill_process(Pid::from_child(&starter), Signal::STOP).expect("SIGSTOP starter");
    guard.child = Some(starter);
    for pid in scope_pids {
        if let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
            let _ = kill_process(raw, Signal::KILL);
        }
    }
    let scope_deadline = Instant::now() + ARRIVES;
    while Instant::now() < scope_deadline {
        let empty = fs::read_to_string(scope_dir.join("cgroup.procs"))
            .is_ok_and(|text| text.trim().is_empty())
            || !scope_dir.exists();
        if empty {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        fs::read_to_string(scope_dir.join("cgroup.procs")).is_ok_and(|text| text.trim().is_empty())
            || !scope_dir.exists(),
        "launcher scope did not empty after SIGKILL"
    );

    assert_exits_within(
        &sleeper,
        ARRIVES,
        "sleeping test child after launcher scope emptied (BindsTo)",
    );
    guard.sleeper_pid = None;
}
