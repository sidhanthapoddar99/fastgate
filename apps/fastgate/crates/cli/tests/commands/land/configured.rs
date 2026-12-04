mod capacity;
mod protection;
mod tools;

use super::{Repo, assert_success, check_branch, git, land_and_check, postsubmit_log};
use std::fs;

#[test]
fn postsubmit_runs_all_automatic_test_targets_on_the_landed_head() {
    if crate::common::guard_off() {
        return;
    }
    let mut repo = Repo::new(
        r#"test "$1" = gate
printf 'fastgate-presubmit-verified %s %s\n' "$FG_LANDING_PRESUBMIT_BASE" "$(git rev-parse HEAD)" >&2"#,
    );
    repo.scratch = Some(tempfile::tempdir_in("/dev/shm").unwrap());
    fs::write(
        repo.main.join("fastgate.toml"),
        r#"[target.default-suite]
runner = "command"
command = ["sh", "-ec", 'test "$(cat input)" != base']

[target.affected-suite]
runner = "command"
selection = "affected"
owns = ["elsewhere/**"]
command = ["sh", "affected.sh"]

[target.affected-suite.presubmit]
smoke = "affected.cases"
full-paths = ["elsewhere/**"]

[target.opt-in-suite]
runner = "command"
selection = "opt-in"
command = ["false"]

[target.lint-only]
rung = "lint"
runner = "command"
follows = ["default-suite"]
command = ["false"]
"#,
    )
    .unwrap();
    fs::write(
        repo.main.join("affected.sh"),
        r#"set -eu
if [ "${1:-}" = --presubmit-cases ]; then
    printf '%s\n' '<testsuite><testcase classname="fixture" name="smoke" time="0.001"/></testsuite>' > "$FASTGATE_JUNIT"
    exit
fi
test "$(cat input)" != red
"#,
    )
    .unwrap();
    fs::write(repo.main.join("affected.cases"), "fixture smoke\n").unwrap();
    git(
        &repo.main,
        &["add", "fastgate.toml", "affected.sh", "affected.cases"],
    );
    git(&repo.main, &["commit", "-qm", "configure test targets"]);
    let green = land_and_check(&repo, "green", "verified\n", 0);
    let red = land_and_check(&repo, "red", "red\n", 1);
    assert_eq!(repo.land(&["status"]).0["pushable"], green["new_main"]);
    assert!(red["receipt"]["batch"]["culprit"].is_null(), "{red}");
    assert_eq!(git(&repo.main, &["rev-parse", "HEAD"]), red["new_main"]);
}

#[test]
fn postsubmit_replays_an_exact_rust_failure_before_reverting() {
    if crate::common::guard_off() {
        return;
    }
    let repo = Repo::configured();
    fs::create_dir(repo.main.join("src")).unwrap();
    fs::write(repo.main.join(".gitignore"), "/target\n").unwrap();
    fs::write(
        repo.main.join("Cargo.toml"),
        "[package]\nname = 'delivery'\nversion = '0.1.0'\nedition = '2024'\n\n[workspace]\n",
    )
    .unwrap();
    crate::common::fixture::lock(&repo.main, "delivery");
    fs::write(
        repo.main.join("src/lib.rs"),
        r#"#[test] fn behavior() { assert_ne!(include_str!("../input").trim(), "bad"); }
#[test] fn unrelated() {}
"#,
    )
    .unwrap();
    fs::write(
        repo.main.join("fastgate.toml"),
        "[target.delivery-tests]\nrunner = 'rust'\nlib = true\n",
    )
    .unwrap();
    git(&repo.main, &["add", "."]);
    git(&repo.main, &["commit", "-qm", "configure native tests"]);
    let broken = repo.branch("broken", "bad\n");
    let path = broken.join("src/lib.rs");
    let mut source = fs::read_to_string(&path).unwrap();
    source.push_str("#[test] fn new_case() { panic!(\"added case fails\"); }\n");
    fs::write(path, source).unwrap();
    git(&broken, &["commit", "-qam", "add a failing case"]);
    let red = check_branch(&repo, "broken", 1);
    assert_eq!(
        red["receipt"]["batch"]["culprit"].to_string(),
        red["id"].as_str().unwrap()
    );
    assert_eq!(
        red["receipt"]["batch"]["reverted_main"],
        git(&repo.main, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        fs::read_to_string(repo.main.join("input")).unwrap(),
        "base\n"
    );
}

#[test]
fn postsubmit_retries_the_same_head_after_foreground_preemption() {
    if crate::common::guard_off() {
        return;
    }
    let repo = Repo::configured();
    let scratch = repo.scratch.as_ref().unwrap().path();
    let ready = scratch.join("ready.sock");
    let socket = std::os::unix::net::UnixDatagram::bind(&ready).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(20)))
        .unwrap();
    let marker = scratch.join("started");
    let command = [
        "python3",
        "-c",
        r#"import pathlib, socket, sys, threading
try:
    pathlib.Path(sys.argv[1]).mkdir()
except FileExistsError:
    sys.exit(0)
with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notify:
    notify.sendto(b'ready', sys.argv[2])
threading.Event().wait()
"#,
        marker.to_str().unwrap(),
        ready.to_str().unwrap(),
    ];
    let command = serde_json::to_string(&command).unwrap();
    fs::write(
        repo.main.join("fastgate.toml"),
        format!("[target.waiting]\nrunner = 'command'\ntimeout = '30s'\ncommand = {command}\n"),
    )
    .unwrap();
    git(&repo.main, &["add", "fastgate.toml"]);
    git(
        &repo.main,
        &["commit", "-qm", "configure the speculative target"],
    );
    repo.branch("topic", "topic\n");
    let (landed, code) = repo.land(&["topic", "--wait"]);
    assert_eq!(code, 0, "{landed}");
    let mut message = [0; 8];
    let received = socket.recv(&mut message).unwrap_or_else(|why| {
        panic!(
            "the postsubmit target did not signal readiness: {why}\n{landed}\n{}",
            postsubmit_log(&landed)
        )
    });
    assert_eq!(&message[..received], b"ready");

    let foreground = repo.command(&["queue", "exec", "--memory", "256MiB", "--", "/usr/bin/true"]);
    assert_success(&foreground);
    let (final_report, code) =
        repo.land(&["--wait-for", landed["id"].as_str().unwrap(), "--postsubmit"]);
    assert_eq!(code, 0, "{final_report}\n{}", postsubmit_log(&final_report));
    assert_eq!(
        final_report["receipt"]["batch"]["checked_main"],
        landed["new_main"]
    );
    assert_eq!(
        final_report["receipt"]["batch"]["attempt"], 2,
        "{final_report}"
    );
    assert_eq!(repo.land(&["status"]).0["pushable"], landed["new_main"]);
}
