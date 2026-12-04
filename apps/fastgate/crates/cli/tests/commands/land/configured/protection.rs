use super::{Repo, assert_success, git, postsubmit_log};
use std::fs;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::Path;
use std::time::Duration;

const WAIT_FOR_RELEASE: &str = r#"import os, socket, sys
ready = sys.argv[1]
with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as hold:
    hold.bind(ready + "." + str(os.getpid()))
    hold.settimeout(30)
    hold.sendto(b"ready", ready)
    assert hold.recv(1) == b"g"
"#;

#[test]
fn foreground_cannot_preempt_the_protected_third_attempt() {
    if crate::common::guard_off() {
        return;
    }
    let repo = Repo::configured();
    let ready = repo.scratch.as_ref().unwrap().path().join("protected.sock");
    let socket = UnixDatagram::bind(&ready).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    configure(&repo, &ready);
    repo.branch("topic", "topic\n");
    let (landed, code) = repo.land(&["topic", "--wait"]);
    assert_eq!(code, 0, "{landed}");

    for _ in 0..2 {
        wait_for_payload(&socket);
        run_foreground(&repo);
    }
    let protected = wait_for_payload(&socket);
    run_foreground(&repo);
    let (status, code) = repo.land(&["status"]);
    assert_eq!(code, 0, "{status}");
    assert!(status["pushable"].is_null(), "{status}");
    assert_eq!(
        status["landings"][0]["value"]["postsubmit"]["state"], "running",
        "{status}"
    );
    socket
        .send_to(b"g", protected.as_pathname().unwrap())
        .unwrap();
    check_protected_pass(&repo, &landed);
}

fn configure(repo: &Repo, ready: &Path) {
    let command = serde_json::to_string(&[
        "/usr/bin/python3",
        "-c",
        WAIT_FOR_RELEASE,
        ready.to_str().unwrap(),
    ])
    .unwrap();
    fs::write(
        repo.main.join("fastgate.toml"),
        format!(
            "[target.waiting]\nrunner = 'command'\nthreads = 1\ntimeout = '40s'\ncommand = {command}\n"
        ),
    )
    .unwrap();
    git(&repo.main, &["add", "fastgate.toml"]);
    git(
        &repo.main,
        &["commit", "-qm", "configure the protected test"],
    );
}

fn wait_for_payload(socket: &UnixDatagram) -> SocketAddr {
    let mut buf = [0; 8];
    let (received, address) = socket
        .recv_from(&mut buf)
        .expect("the postsubmit payload signals readiness");
    assert_eq!(&buf[..received], b"ready");
    address
}

fn run_foreground(repo: &Repo) {
    let output = repo.command(&["queue", "exec", "--memory", "256MiB", "--", "/usr/bin/true"]);
    assert_success(&output);
}

fn check_protected_pass(repo: &Repo, landed: &serde_json::Value) {
    let id = landed["id"].as_str().unwrap();
    let (report, code) = repo.land(&["--wait-for", id, "--postsubmit"]);
    assert_eq!(code, 0, "{report}\n{}", postsubmit_log(&report));
    let batch = &report["receipt"]["batch"];
    assert_eq!(batch["checked_main"], landed["new_main"], "{report}");
    assert_eq!(batch["attempt"], 3, "{report}");
    assert_eq!(batch["policy"]["lane"], "protected", "{report}");
    assert_eq!(batch["policy"]["confirmed_preemptions"], 2, "{report}");
    assert_eq!(repo.land(&["status"]).0["pushable"], landed["new_main"]);
}
