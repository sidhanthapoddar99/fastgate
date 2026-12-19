//! Stopped sibling suites get SIGTERM and a bounded grace before SIGKILL: a suite that cleans up
//! exits promptly on the event, while suites that ignore SIGTERM are killed after one grace in
//! parallel rather than once per sibling.

use crate::common::{LIGHT_JOBS, Sample, alive, code, commit, fixture};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn read_pid(path: &Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("pid file")
        .trim()
        .parse()
        .expect("pid")
}

fn elapsed_since_marker(path: &Path) -> Duration {
    let written = std::fs::metadata(path)
        .expect("fail marker metadata")
        .modified()
        .expect("fail marker mtime");
    SystemTime::now()
        .duration_since(written)
        .unwrap_or_else(|_| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let at = written.duration_since(UNIX_EPOCH).unwrap_or_default();
            now.saturating_sub(at)
        })
}

fn target_field<'a>(doc: &'a Value, name: &str, field: &str) -> Option<&'a str> {
    doc["targets"]
        .as_array()?
        .iter()
        .find(|target| target["name"] == name)?[field]
        .as_str()
}

#[test]
fn a_stopped_sibling_runs_its_sigterm_cleanup_and_exits_early() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "2"
memory = "384MiB"

[target.sibling]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'cleanup() { kill "$child" 2>/dev/null; printf cleaned > cleaned.marker.tmp && mv cleaned.marker.tmp cleaned.marker; exit 0; }; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > sibling.pid; touch sibling.ready; wait "$child"',
]

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'i=0; while [ ! -f sibling.ready ] && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f sibling.ready ] || exit 2; touch fail.at; exit 1',
]
"#,
    )
    .unwrap();

    let (doc, out) = sample.json_env(&["run", "sibling", "breaker"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "sibling", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("cleaned.marker"))
            .ok()
            .as_deref(),
        Some("cleaned"),
        "stopped sibling must run its SIGTERM cleanup handler before exit: {doc:#}"
    );
    assert!(
        !alive(read_pid(&root.join("sibling.pid"))),
        "sibling process must be dead"
    );
    let after_fail = elapsed_since_marker(&root.join("fail.at"));
    assert!(
        after_fail < Duration::from_secs(6),
        "sibling exited on SIGTERM, so wait should end on the event rather than the 10s grace: {after_fail:?}"
    );
}

#[test]
fn siblings_ignoring_sigterm_are_killed_after_one_grace_in_parallel() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "3"
memory = "384MiB"

[target.ignorer-a]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'trap "" TERM; printf "%s\n" "$$" > a.pid; touch a.ready; exec sleep 60',
]

[target.ignorer-b]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'trap "" TERM; printf "%s\n" "$$" > b.pid; touch b.ready; exec sleep 60',
]

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'i=0; while { [ ! -f a.ready ] || [ ! -f b.ready ]; } && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f a.ready ] && [ -f b.ready ] || exit 2; touch fail.at; exit 1',
]
"#,
    )
    .unwrap();

    let (doc, out) = sample.json_env(&["run", "ignorer-a", "ignorer-b", "breaker"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "ignorer-a", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "ignorer-b", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert!(
        !alive(read_pid(&root.join("a.pid"))),
        "ignorer-a must be killed at the grace"
    );
    assert!(
        !alive(read_pid(&root.join("b.pid"))),
        "ignorer-b must be killed at the grace"
    );
    let after_fail = elapsed_since_marker(&root.join("fail.at"));
    assert!(
        after_fail >= Duration::from_secs(9),
        "SIGTERM-ignoring siblings should receive the full 10s grace before SIGKILL: {after_fail:?}"
    );
    assert!(
        after_fail < Duration::from_secs(17),
        "two SIGTERM-ignoring siblings must pay the 10s grace once in parallel, not twice: {after_fail:?}"
    );
}

fn rust_case_sample(lib_rs: &str, state: &Path) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("src")).expect("src dir");
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'stop-grace-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("Cargo.toml");
    std::fs::write(root.join("src/lib.rs"), lib_rs).expect("src/lib.rs");
    std::fs::write(root.join(".gitignore"), "/target\n").expect(".gitignore");
    fixture::lock(root, "stop-grace-fixture");
    let state_dir = state.display();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            r#"
[share]
cpu = "2"

[target.rust]
runner = "rust"
lib = true
threads = 1
budget = "60s"

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'i=0; while [ ! -f "{state_dir}/ready" ] && [ "$i" -lt 600 ]; do sleep 0.05; i=$((i+1)); done; [ -f "{state_dir}/ready" ] || exit 2; touch "{state_dir}/fail.at"; exit 1',
]
"#
        ),
    )
    .expect("fastgate.toml");
    commit(root, "rust stop-grace fixture");
    sample
}

fn run_rust_fixture(
    sample: &Sample,
    args: &[&str],
    extra: &[(&str, &str)],
) -> (Value, std::process::Output) {
    let mut full: Vec<&str> = args.to_vec();
    full.push("--json");
    let vars: Vec<_> = [LIGHT_JOBS]
        .into_iter()
        .chain(extra.iter().copied())
        .collect();
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &full,
        &vars,
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON ({e}): stdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (doc, out)
}

#[test]
fn a_stopped_rust_case_runs_its_sigterm_cleanup_and_reruns_fresh() {
    let state = tempfile::tempdir().expect("state dir");
    let lib_rs = r#"
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static TERMS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_term(_: i32) {
    TERMS.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

#[test]
fn case_one() {
    let state = PathBuf::from(std::env::var("FG_STOP_STATE").expect("state dir"));
    if state.join("allow-pass").exists() {
        fs::write(state.join("ran-fresh.marker"), b"fresh").unwrap();
        return;
    }
    unsafe { signal(15, on_term); }
    let mut helper = Command::new("/bin/sh")
        .args(["-c", "exec sleep 60"])
        .spawn()
        .unwrap();
    fs::write(state.join("case.pid"), format!("{}\n", std::process::id())).unwrap();
    fs::write(state.join("helper.pid"), format!("{}\n", helper.id())).unwrap();
    fs::write(state.join("ready"), b"ready").unwrap();
    while TERMS.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Brief cleanup work so a second overlapping SIGTERM or immediate SIGKILL would interrupt it.
    std::thread::sleep(Duration::from_millis(150));
    let _ = helper.kill();
    let _ = helper.wait();
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.join("term.count"))
        .unwrap();
    writeln!(log, "{}", TERMS.load(Ordering::SeqCst)).unwrap();
    fs::write(state.join("cleaned.marker.tmp"), b"cleaned").unwrap();
    fs::rename(state.join("cleaned.marker.tmp"), state.join("cleaned.marker")).unwrap();
}
"#;
    let sample = rust_case_sample(lib_rs, state.path());
    let state_str = state.path().to_str().unwrap();

    let (doc, out) = run_rust_fixture(
        &sample,
        &["run", "rust", "breaker"],
        &[("FG_STOP_STATE", state_str)],
    );
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "rust", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert_eq!(
        std::fs::read_to_string(state.path().join("cleaned.marker"))
            .ok()
            .as_deref(),
        Some("cleaned"),
        "stopped Rust native case must run its SIGTERM cleanup handler before exit: {doc:#}"
    );
    assert_eq!(
        std::fs::read_to_string(state.path().join("term.count"))
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1"),
        "stopped Rust native case must receive SIGTERM exactly once"
    );
    assert!(
        !alive(read_pid(&state.path().join("case.pid"))),
        "Rust case process must be dead"
    );
    assert!(
        !alive(read_pid(&state.path().join("helper.pid"))),
        "Rust case helper must be dead"
    );
    let after_fail = elapsed_since_marker(&state.path().join("fail.at"));
    assert!(
        after_fail < Duration::from_secs(6),
        "Rust case exited on SIGTERM, so wait should end on the event rather than the 10s grace: {after_fail:?}"
    );

    // Repo inputs did not change: a stopped target must never leave a cached pass behind.
    std::fs::write(state.path().join("allow-pass"), b"ok").expect("allow pass");
    let (fresh, fresh_out) =
        run_rust_fixture(&sample, &["run", "rust"], &[("FG_STOP_STATE", state_str)]);
    assert_eq!(code(&fresh_out), 0, "{fresh:#}");
    assert_eq!(
        target_field(&fresh, "rust", "status"),
        Some("passed"),
        "{fresh:#}"
    );
    assert_ne!(
        target_field(&fresh, "rust", "state"),
        Some("reused"),
        "stopped Rust target must run fresh on the next run: {fresh:#}"
    );
    assert_eq!(
        std::fs::read_to_string(state.path().join("ran-fresh.marker"))
            .ok()
            .as_deref(),
        Some("fresh"),
        "follow-up run must execute the Rust test case fresh: {fresh:#}"
    );
}

#[test]
fn a_stopped_rust_case_ignoring_sigterm_is_killed_at_the_grace() {
    let state = tempfile::tempdir().expect("state dir");
    let lib_rs = r#"
use std::fs;
use std::path::PathBuf;
use std::process::Command;

unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

#[test]
fn case_one() {
    let state = PathBuf::from(std::env::var("FG_STOP_STATE").expect("state dir"));
    // SIG_IGN = 1 on Linux
    unsafe { signal(15, 1); }
    let mut helper = Command::new("/bin/sh")
        .args(["-c", "trap '' TERM; exec sleep 60"])
        .spawn()
        .unwrap();
    fs::write(state.join("case.pid"), format!("{}\n", std::process::id())).unwrap();
    fs::write(state.join("helper.pid"), format!("{}\n", helper.id())).unwrap();
    fs::write(state.join("ready"), b"ready").unwrap();
    let _ = helper.wait();
}
"#;
    let sample = rust_case_sample(lib_rs, state.path());
    let state_str = state.path().to_str().unwrap();

    let (doc, out) = run_rust_fixture(
        &sample,
        &["run", "rust", "breaker"],
        &[("FG_STOP_STATE", state_str)],
    );
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "rust", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert!(
        !alive(read_pid(&state.path().join("case.pid"))),
        "SIGTERM-ignoring Rust case must be killed at the grace"
    );
    assert!(
        !alive(read_pid(&state.path().join("helper.pid"))),
        "SIGTERM-ignoring Rust case helper must be killed at the grace"
    );
    let after_fail = elapsed_since_marker(&state.path().join("fail.at"));
    assert!(
        after_fail >= Duration::from_secs(9),
        "SIGTERM-ignoring Rust case must receive the full 10s grace before SIGKILL: {after_fail:?}"
    );
    assert!(
        after_fail < Duration::from_secs(17),
        "SIGTERM-ignoring Rust case must be killed promptly once the 10s grace expires: {after_fail:?}"
    );
}

fn wait_for_file(path: &Path) {
    let end = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < end,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_standalone_native_case_supervisor_gives_sigterm_grace_and_kills_on_control_close() {
    let bin = env!("CARGO_BIN_EXE_fastgate");

    // 1. SIGTERM with open control pipe gives the case polite grace to run its cleanup handler.
    let dir = tempfile::tempdir().expect("standalone polite dir");
    let report = dir.path().join("outcome");
    let script = format!(
        r#"cleanup() {{ printf 'term\n' >> "{d}/term.count"; kill "$child" 2>/dev/null; printf cleaned > "{d}/cleaned.tmp" && mv "{d}/cleaned.tmp" "{d}/cleaned"; exit 0; }}; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > "{d}/case.pid"; printf "%s\n" "$child" > "{d}/helper.pid"; touch "{d}/ready"; wait "$child""#,
        d = dir.path().display()
    );
    let mut supervisor = Command::new(bin)
        .args([
            "__fastgate-native-case",
            report.to_str().unwrap(),
            &Duration::from_secs(30).as_nanos().to_string(),
            &Duration::from_secs(2).as_nanos().to_string(),
            "0",
            "/bin/sh",
            "-c",
            &script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("standalone supervisor");
    let _control = supervisor.stdin.take().expect("control pipe");
    wait_for_file(&dir.path().join("ready"));
    let pid = rustix::process::Pid::from_raw(supervisor.id() as i32).expect("pid");
    let sent = Instant::now();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM");
    let status = supervisor.wait().expect("supervisor exits");
    assert!(
        !status.success(),
        "stopped standalone supervisor must not report success"
    );
    assert!(
        sent.elapsed() < Duration::from_secs(5),
        "standalone supervisor should exit promptly once the case cleans up: {:?}",
        sent.elapsed()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("cleaned"))
            .ok()
            .as_deref(),
        Some("cleaned"),
        "standalone supervisor must let the case run its SIGTERM cleanup"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("term.count"))
            .unwrap_or_default()
            .lines()
            .count(),
        1
    );
    assert!(!alive(read_pid(&dir.path().join("case.pid"))));
    assert!(!alive(read_pid(&dir.path().join("helper.pid"))));

    // 2. Closing the control pipe (parent lost) still SIGKILLs immediately with no grace.
    let dir2 = tempfile::tempdir().expect("standalone hard dir");
    let report2 = dir2.path().join("outcome");
    let script2 = format!(
        r#"cleanup() {{ sleep 1; printf cleaned > "{d}/cleaned"; exit 0; }}; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > "{d}/case.pid"; printf "%s\n" "$child" > "{d}/helper.pid"; touch "{d}/ready"; wait "$child""#,
        d = dir2.path().display()
    );
    let mut supervisor2 = Command::new(bin)
        .args([
            "__fastgate-native-case",
            report2.to_str().unwrap(),
            &Duration::from_secs(30).as_nanos().to_string(),
            &Duration::from_secs(2).as_nanos().to_string(),
            "0",
            "/bin/sh",
            "-c",
            &script2,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("standalone supervisor 2");
    let control2 = supervisor2.stdin.take().expect("control pipe 2");
    wait_for_file(&dir2.path().join("ready"));
    let closed = Instant::now();
    drop(control2);
    let status2 = supervisor2.wait().expect("supervisor 2 exits");
    assert!(!status2.success());
    assert!(
        closed.elapsed() < Duration::from_secs(3),
        "closed control pipe must hard-kill immediately: {:?}",
        closed.elapsed()
    );
    assert!(
        !dir2.path().join("cleaned").exists(),
        "closed control pipe must SIGKILL without polite grace"
    );
    assert!(!alive(read_pid(&dir2.path().join("case.pid"))));
    assert!(!alive(read_pid(&dir2.path().join("helper.pid"))));
}
