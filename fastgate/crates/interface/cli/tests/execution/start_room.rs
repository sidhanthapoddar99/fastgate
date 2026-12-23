//! A command inside a run starts once the machine has room for it. The run says what it waits for,
//! while it waits and at its end, and the wait is no part of the command's time or time limit.

use crate::common::{self, FIXED_QUEUE, Sample, busy, code};
use fastgate_base::{amount::Amount, format::bytes};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const LACK: &str = "below the memory floor of";

/// Targets whose commands start only after their step, which ends when the test says so.
fn project(s: &Sample, targets: &[&str]) {
    let step = r#"
[step.held]
command = ["sh", "-c", "touch held; until [ -e go ]; do sleep 0.02; done"]
"#;
    let target = |name: &&str| {
        format!(
            r#"
[target.{name}]
runner = "command"
needs = ["held"]
command = ["sleep", "2"]
timeout = "4s"
"#
        )
    };
    let targets: String = targets.iter().map(target).collect();
    s.write(
        "fastgate.toml",
        &common::bounded(&(step.to_owned() + &targets)),
    );
}

/// Starts a run of the project, and holds it before its command starts until [`go`] is called.
/// Gives the run and its ID.
fn held(s: &Sample, args: &[&str]) -> (std::process::Child, String) {
    let run = busy::piped(s.command().args(args).envs([FIXED_QUEUE]));
    let mark = s.dir.path().join("held");
    busy::until("the step runs", || mark.exists());
    (run, s.running_lease())
}

fn go(s: &Sample) {
    s.write("go", "");
}

/// A held run on a machine that is short of memory from then on, and the floor to set back.
fn short_of_memory(s: &Sample, args: &[&str]) -> (std::process::Child, String, u64) {
    let (run, lease) = held(s, args);
    let floor = s.keep_free(&lease, "floor", u64::MAX);
    go(s);
    (run, lease, floor)
}

#[test]
fn a_wait_for_room_is_told_and_is_no_time_of_the_command() {
    let s = Sample::new();
    project(&s, &["slow"]);
    let (run, lease, floor) = short_of_memory(&s, &["run", "--json"]);
    let mut waits = Value::Null;
    busy::until("the queue tells the wait", || {
        let (doc, _) = s.json_env(&["queue"], &[FIXED_QUEUE]);
        waits = doc["queue"]["running"][0]["targets"][0]["waits"].clone();
        waits.is_string()
    });
    let began = Instant::now();
    assert!(waits.as_str().unwrap().contains(LACK), "{waits}");
    let told = common::stdout(&s.run_env(&["queue"], &[FIXED_QUEUE]));
    assert!(
        told.contains("slow waits for room to start a command: "),
        "{told}"
    );
    // Together with the command's own two seconds, this wait is longer than the time limit.
    std::thread::sleep(Duration::from_millis(2_500).saturating_sub(began.elapsed()));
    s.keep_free(&lease, "floor", floor);

    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    let target = common::target(&doc, "slow");
    let wait = &target["start_wait"];
    assert!(
        wait["why"].as_str().is_some_and(|why| why.contains(LACK)),
        "{target}"
    );
    let waited = wait["waited_ms"].as_u64().expect("a wait");
    assert!((2_500..15_000).contains(&waited), "{target}");

    let of = format!(
        "for room to start a command: {}",
        wait["why"].as_str().unwrap()
    );
    let took = fastgate_base::format::duration(waited);
    let said = format!("fastgate waited {took} {of}");
    let log = std::fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
    // It times this one wait. The report also counts the look that found room at once.
    assert_eq!(log.matches(&of).count(), 1, "{log}");
    assert!(
        log.contains("exit Some(0) after 2."),
        "the command's own time: {log}"
    );
    let log = std::fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
    let live = log
        .matches("slow waits for room to start a command: ")
        .count();
    assert!(
        live >= 2,
        "once by itself and once with the progress: {log}"
    );
    assert_eq!(log.matches(&format!("slow: {said}")).count(), 1, "{log}");
}

/// Targets that run side by side have a worker each. The run waits before it starts one, so no
/// worker can tell that wait.
#[test]
fn a_worker_that_waits_for_room_is_told_at_its_target() {
    let s = Sample::new();
    project(&s, &["one", "two"]);
    let (run, lease, floor) = short_of_memory(&s, &["run", "--json"]);
    busy::until("the queue tells both waits", || {
        let (doc, _) = s.json_env(&["queue"], &[FIXED_QUEUE]);
        let targets = &doc["queue"]["running"][0]["targets"];
        targets[0]["waits"].is_string() && targets[1]["waits"].is_string()
    });
    s.keep_free(&lease, "floor", floor);

    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    for name in ["one", "two"] {
        let wait = &common::target(&doc, name)["start_wait"];
        assert!(wait["waited_ms"].as_u64() >= Some(1_000), "{doc}");
        assert!(wait["why"].as_str().unwrap().contains(LACK), "{doc}");
    }
}

/// A sample whose disks have as many bytes left as this file says, once it exists.
fn on_a_disk() -> (Sample, std::path::PathBuf) {
    let s = Sample::new();
    std::fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        "[reserve]\ndisk-floor = '5%'\n",
    )
    .expect("a floor");
    let left = s.dir.path().join("left");
    (s, left)
}

/// Its tests would fail for want of space, which looks like a fault of the code. It does not wait
/// either, because its wait would free nothing.
#[test]
fn a_run_starts_no_command_on_a_full_disk() {
    let (s, left) = on_a_disk();
    project(&s, &["one"]);
    let mut run = s.command();
    run.args(["run", "--json"])
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let run = busy::piped(&mut run);
    let mark = s.dir.path().join("held");
    busy::until("the step runs", || mark.exists());
    s.write("left", "1048576");
    // What was read before counts for a second.
    std::thread::sleep(Duration::from_millis(1_100));
    let began = Instant::now();
    go(&s);
    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(began.elapsed() < Duration::from_secs(2), "it did not wait");
    common::conforms(&s, &["run"], &doc);
    let target = common::target(&doc, "one");
    assert_eq!(target["status"], "not_run", "{target}");
    let said = target["diagnostics"].to_string() + &doc["diagnostics"].to_string();
    assert!(said.contains("FG8037"), "{doc}");
    assert!(
        said.contains("has 1.0 MiB free, and a command starts only with 512.0 MiB"),
        "{doc}"
    );
}

/// Its workers have yet to claim what they write to, but the run has its threads.
#[test]
fn a_run_whose_workers_start_below_the_disk_floor_goes_on() {
    let (s, left) = on_a_disk();
    project(&s, &["one", "two"]);
    let mut run = s.command();
    run.args(["run", "--json"])
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let run = busy::piped(&mut run);
    let mark = s.dir.path().join("held");
    busy::until("the step runs", || mark.exists());
    // Below the floor of 5 GiB, and above what a command needs.
    s.write("left", "2147483648");
    go(&s);
    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    assert!(doc["diagnostics"].to_string().contains("FG8036"), "{doc}");
}

/// A command that takes its share from the run around it is a command of that run.
#[test]
fn a_command_queued_inside_a_run_does_not_start_on_a_full_disk() {
    let (s, left) = on_a_disk();
    let inner = "echo 1048576 > left; exec \"$1\" queue exec --memory 32MiB -- touch nested";
    let mut outer = s.command();
    outer
        .args(["queue", "exec", "--memory", "64MiB", "--"])
        .args(["sh", "-c", inner, "sh", env!("CARGO_BIN_EXE_fastgate")])
        .env("FG_TEST_DISK_LEFT", &left);
    let out = busy::piped(&mut outer).wait_with_output().expect("it ends");
    let said = common::stderr(&out);
    assert_eq!(code(&out), 3, "{said}");
    let lacks = "has 1.0 MiB free, and a command starts only with 512.0 MiB";
    assert!(said.contains(lacks), "{said}");
    assert!(!s.dir.path().join("nested").exists());
}

/// The disk falls below the floor in the last moment of a run that takes less time than from one
/// look to the next.
#[test]
fn a_short_run_says_what_it_left_on_a_disk() {
    let (s, left) = on_a_disk();
    let target = "[target.fills]\nrunner = \"command\"\n\
                  command = [\"sh\", \"-c\", \"echo 1073741824 > left\"]\n";
    s.write("fastgate.toml", &common::bounded(target));
    let mut run = s.command();
    run.args(["run", "--json"])
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let out = busy::piped(&mut run).wait_with_output().expect("it ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    let said: Vec<_> = doc["diagnostics"].as_array().unwrap().iter().collect();
    let low: Vec<_> = said.iter().filter(|d| d["code"] == "FG8036").collect();
    assert_eq!(low.len(), 1, "{doc}");
}

/// A run that has its threads does not wait for a disk, because its wait would free nothing. It
/// goes on, and says once what the disk has left.
#[test]
fn a_run_goes_on_below_the_disk_floor_and_says_so_once() {
    let s = Sample::new();
    std::fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        "[reserve]\ndisk-floor = '1KiB'\n",
    )
    .expect("a floor");
    project(&s, &["one", "two"]);
    let (run, lease) = held(&s, &["run", "--json"]);
    // The sample lies in memory, so the run gets the machine's own disk, and a floor that only an
    // empty one keeps.
    let disk = fastgate_queue::disk::Space::read("/".as_ref(), Amount::Count(0));
    let floor = disk
        .expect("readable")
        .expect("a disk")
        .user_capacity_ceiling;
    s.change_lease(&lease, |lease| {
        assert_eq!(lease["disk"]["floor"], json!({"count": 1024}), "{lease}");
        lease["disk"] = json!({"floor": {"count": floor}, "paths": ["/"]});
    });
    go(&s);

    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    for name in ["one", "two"] {
        assert!(
            common::target(&doc, name).get("start_wait").is_none(),
            "{doc}"
        );
    }
    let said: Vec<_> = doc["diagnostics"].as_array().unwrap().iter().collect();
    let low: Vec<_> = said.iter().filter(|d| d["code"] == "FG8036").collect();
    assert_eq!(low.len(), 1, "{doc}");
    assert_eq!(low[0]["severity"], "warning");
    let cause = low[0]["cause"].as_str().unwrap();
    let below = format!("free, below the disk floor of {}", bytes(floor));
    assert!(
        cause.starts_with("/ has ") && cause.contains(&below),
        "{cause}"
    );
}
