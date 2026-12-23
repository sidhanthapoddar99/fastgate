//! A command inside a run starts once the machine has room for it. The run says what it waits for,
//! while it waits and at its end, and the wait is no part of the command's time or time limit.

use crate::common::{self, FIXED_QUEUE, Sample, busy, code};
use serde_json::Value;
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

/// Starts a run of the project and makes the machine short of memory before its command starts.
/// Gives the run, its ID and the floor to set back.
fn held(s: &Sample, args: &[&str]) -> (std::process::Child, String, u64) {
    let run = busy::piped(s.command().args(args).envs([FIXED_QUEUE]));
    let mark = s.dir.path().join("held");
    busy::until("the step runs", || mark.exists());
    let lease = s.queue_entries("leases").find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        name.strip_suffix(".json").map(str::to_owned)
    });
    let lease = lease.expect("the run's lease");
    let floor = s.keep_free(&lease, "floor", u64::MAX);
    s.write("go", "");
    (run, lease, floor)
}

#[test]
fn a_wait_for_room_is_told_and_is_no_time_of_the_command() {
    let s = Sample::new();
    project(&s, &["slow"]);
    let (run, lease, floor) = held(&s, &["run", "--json"]);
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
    let (run, lease, floor) = held(&s, &["run", "--json"]);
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
