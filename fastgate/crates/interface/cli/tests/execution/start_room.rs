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
    // The claims of the run's workers lie beside its lease, and keep nothing free.
    let lease = s.queue_entries("leases").find_map(|entry| {
        let lease: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
        let run = lease["run"].as_str().filter(|_| lease["kept"].is_object());
        run.map(str::to_owned)
    });
    (run, lease.expect("the run's lease"))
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

    let said = format!(
        "fastgate waited {} for room to start a command: {}",
        fastgate_base::format::duration(waited),
        wait["why"].as_str().unwrap()
    );
    let log = std::fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
    assert_eq!(log.matches(&said).count(), 1, "{log}");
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
