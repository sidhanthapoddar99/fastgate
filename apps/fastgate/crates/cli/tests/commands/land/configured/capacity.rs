use super::{Repo, assert_success, git};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::Value;
use std::fs;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

#[test]
fn postsubmit_defers_with_foreground_work_then_checks_the_same_batch() {
    if crate::common::guard_off() {
        return;
    }
    let (repo, marker) = configured_repo();
    let (initial, code) = repo.land(&["status"]);
    assert_eq!(code, 0, "{initial}");
    assert!(initial["pushable"].is_null(), "{initial}");
    repo.branch("topic", "topic\n");
    let ready = marker.with_file_name("foreground.sock");
    let (landed, deferred) = std::thread::scope(|scope| {
        let listener = UnixListener::bind(&ready).unwrap();
        let foreground = scope.spawn(|| hold_foreground(&repo, &ready));
        let stream = accept_foreground(&listener);
        let (landed, code) = repo.land(&["topic", "--wait"]);
        assert_eq!(code, 0, "{landed}");
        let deferred = wait_status(&repo, "deferred");
        assert_deferral(&deferred, &landed);
        assert!(!marker.exists(), "{deferred}");
        stream.shutdown(Shutdown::Write).unwrap();
        assert_success(&foreground.join().unwrap());
        (landed, deferred)
    });
    let final_status = wait_status(&repo, "finished");
    let receipt = latest(&final_status);
    assert_eq!(
        receipt["postsubmit"]["result"]["verdict"], "passed",
        "{final_status}"
    );
    assert_eq!(receipt["batch"]["id"], latest(&deferred)["batch"]["id"]);
    assert_eq!(receipt["batch"]["checked_main"], landed["new_main"]);
    assert_eq!(final_status["pushable"], landed["new_main"]);
    assert!(marker.is_file(), "{final_status}");
}

#[test]
fn postsubmit_cannot_run_with_a_reserve_that_leaves_fewer_than_eight_threads() {
    if crate::common::guard_off() {
        return;
    }
    let (repo, marker) = configured_repo();
    let home = repo.home.join(fastgate_home::DEFAULT_DIR);
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("fastgate.toml"), "[reserve]\ncpu = '9'\n").unwrap();
    repo.branch("topic", "topic\n");
    let (landed, code) = repo.land(&["topic", "--wait"]);
    assert_eq!(code, 0, "{landed}");
    let status = wait_status(&repo, "finished");
    let receipt = latest(&status);
    assert_eq!(
        receipt["batch"]["checked_main"], landed["new_main"],
        "{status}"
    );
    assert_eq!(
        receipt["postsubmit"]["result"]["verdict"], "could-not-run",
        "{status}"
    );
    let reason = receipt["batch"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("8 threads") && reason.contains("16 GiB"),
        "{status}"
    );
    assert!(!marker.exists(), "{status}");
    assert!(status["pushable"].is_null(), "{status}");
    let (report, code) = repo.land(&["--wait-for", landed["id"].as_str().unwrap(), "--postsubmit"]);
    assert_eq!(code, 3, "{report}");
}

const HOLD_FOREGROUND: &str = r#"import socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as hold:
    hold.settimeout(45)
    hold.connect(sys.argv[1])
    assert hold.recv(1) == b''
"#;

fn hold_foreground(repo: &Repo, ready: &Path) -> Output {
    repo.command(&[
        "queue",
        "exec",
        "--threads",
        "1",
        "--memory",
        "256MiB",
        "--",
        "python3",
        "-c",
        HOLD_FOREGROUND,
        ready.to_str().unwrap(),
    ])
}

fn accept_foreground(listener: &UnixListener) -> UnixStream {
    let timeout = Timespec {
        tv_sec: 15,
        tv_nsec: 0,
    };
    let mut ready = [PollFd::new(listener, PollFlags::IN)];
    assert_eq!(
        poll(&mut ready, Some(&timeout)).unwrap(),
        1,
        "foreground did not start"
    );
    listener.accept().unwrap().0
}

fn configured_repo() -> (Repo, PathBuf) {
    let repo = Repo::configured();
    let marker = repo.scratch.as_ref().unwrap().path().join("postsubmit-ran");
    let command = serde_json::to_string(&["/usr/bin/touch", marker.to_str().unwrap()]).unwrap();
    fs::write(
        repo.main.join("fastgate.toml"),
        format!("[target.marker]\nrunner = 'command'\ncommand = {command}\n"),
    )
    .unwrap();
    git(&repo.main, &["add", "fastgate.toml"]);
    git(&repo.main, &["commit", "-qm", "configure postsubmit"]);
    (repo, marker)
}

fn wait_status(repo: &Repo, expected: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (status, code) = repo.land(&["status"]);
        assert_eq!(code, 0, "{status}");
        let state = &latest(&status)["postsubmit"]["state"];
        if state == expected {
            return status;
        }
        assert!(
            state != "finished" && Instant::now() < deadline,
            "waiting for {expected}: {status}"
        );
        std::thread::park_timeout(Duration::from_millis(50));
    }
}

fn latest(status: &Value) -> &Value {
    &status["landings"].as_array().unwrap().last().unwrap()["value"]
}

fn assert_deferral(status: &Value, landed: &Value) {
    let batch = &latest(status)["batch"];
    assert_eq!(batch["checked_main"], landed["new_main"], "{status}");
    let reason = batch["reason"].as_str().unwrap();
    assert!(!reason.is_empty(), "{status}");
    let deferral = &batch["deferral"];
    let since = deferral["since_ms"].as_u64().unwrap();
    let next = deferral["next_probe_ms"].as_u64().unwrap();
    assert!(since > 0 && next > since, "{status}");
    assert!(status["pushable"].is_null(), "{status}");
}
