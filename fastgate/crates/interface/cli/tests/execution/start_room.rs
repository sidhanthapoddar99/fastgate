//! A command inside a run starts once the machine has room for it. The run says what it waits for,
//! while it waits and at its end, and the wait is no part of the command's time or time limit.

use crate::common::{self, FIXED_QUEUE, Sample, busy, code, fixture};
use fastgate_base::{amount::Amount, format::bytes};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const LACK: &str = "below the memory floor of";

/// A recipe that ends when the test says so, see [`held`]. It says nothing of what it makes, so it
/// runs every time.
pub(super) const HELD: (&str, &str) = (
    "recipes/held.yaml",
    "run: [sh, -c, 'touch held; until [ -e go ]; do sleep 0.02; done']\n",
);

/// The checks `names` of the boundary `all`, whose `command` starts only after their recipe.
fn project(s: &Sample, names: &[&str], command: &[&str]) {
    let check = |name: &&str| {
        format!("  {name}: {{ type: test, run: {command:?}, recipes: [held], limit: 4s }}\n")
    };
    let checks: String = names.iter().map(check).collect();
    let all = format!("paths: ['**']\ncustom:\n{checks}");
    s.config(&[HELD, ("boundaries/all.yaml", &all)]);
}

/// Starts a run of the project, and holds it before its command starts until [`go`] is called.
/// Gives the run and its ID.
pub(super) fn held(s: &Sample, args: &[&str]) -> (busy::Running, String) {
    let run = at_recipe(s, s.command().args(args).envs([FIXED_QUEUE]));
    (run, s.running_lease())
}

fn at_recipe(s: &Sample, command: &mut std::process::Command) -> busy::Running {
    let mut run = busy::piped(command);
    let mark = s.dir.path().join("held");
    busy::until_beside(&mut run, "the recipe runs", || mark.exists());
    run
}

pub(super) fn go(s: &Sample) {
    s.write("go", "");
}

/// A held run on a machine that is short of memory from then on, and the floor to set back.
fn short_of_memory(s: &Sample, args: &[&str]) -> (busy::Running, String, u64) {
    let (run, lease) = held(s, args);
    let floor = s.keep_free(&lease, "floor", u64::MAX);
    go(s);
    (run, lease, floor)
}

#[test]
fn a_wait_for_room_is_told_and_is_no_time_of_the_command() {
    let s = Sample::new();
    project(&s, &["slow"], &["sleep", "2"]);
    let (mut run, lease, floor) = short_of_memory(&s, &["run", "--only", "tests", "--json"]);
    let mut waits = Value::Null;
    busy::until_beside(&mut run, "the queue tells the wait", || {
        let (doc, _) = s.json_env(&["queue"], &[FIXED_QUEUE]);
        waits = doc["queue"]["running"][0]["targets"][0]["waits"].clone();
        waits.is_string()
    });
    let began = Instant::now();
    assert!(waits.as_str().unwrap().contains(LACK), "{waits}");
    let told = common::stdout(&s.run_env(&["queue"], &[FIXED_QUEUE]));
    assert!(
        told.contains("all.slow waits for room to start a command: "),
        "{told}"
    );
    // The queue tells a wait of a second. Together with these and the command's own two seconds, this
    // one is longer than the time limit, which it may not reach by itself.
    std::thread::sleep(Duration::from_millis(1_200).saturating_sub(began.elapsed()));
    s.keep_free(&lease, "floor", floor);

    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    let target = common::target(&doc, "all.slow");
    let wait = &target["start_wait"];
    assert!(
        wait["why"].as_str().is_some_and(|why| why.contains(LACK)),
        "{target}"
    );
    let waited = wait["waited_ms"].as_u64().expect("a wait");
    assert!((2_200..15_000).contains(&waited), "{target}");
    let others = target["others_wait_ms"].as_u64().expect("the same wait");
    let wall = target["wall_ms"].as_f64().expect("a time") as u64;
    assert!(
        others + 100 >= waited && others + 1_900 <= wall,
        "the command's own two seconds are no wait: {target}"
    );

    let of = format!(
        "for room to start a command: {}",
        wait["why"].as_str().unwrap()
    );
    let took = fastgate_base::format::duration(waited);
    let said = format!("fastgate waited {took} {of}");
    let log = std::fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
    // One wait has one number, in the log and in the report.
    assert_eq!(log.matches(&of).count(), 1, "{log}");
    let own = log.split_once("exit Some(0) after ").expect("its end").1;
    let own: f64 = own.split('s').next().unwrap().parse().expect("a time");
    // The log rounds to a tenth of a second.
    assert!(
        (own * 1_000.0) as u64 + waited <= wall + 100,
        "the command's own time holds no wait: {log}"
    );
    let log = std::fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
    let live = log
        .matches("all.slow waits for room to start a command: ")
        .count();
    assert!(
        live >= 2,
        "once by itself and once with the progress: {log}"
    );
    assert_eq!(
        log.matches(&format!("all.slow: {said}")).count(),
        1,
        "{log}"
    );
}

/// Checks that run side by side have a worker each. The run waits before it starts one, so no
/// worker can tell that wait.
#[test]
fn a_worker_that_waits_for_room_is_told_at_its_check() {
    let s = Sample::new();
    project(&s, &["one", "two"], &["true"]);
    let (mut run, lease, floor) = short_of_memory(&s, &["run", "--only", "tests", "--json"]);
    busy::until_beside(&mut run, "the queue tells both waits", || {
        let (doc, _) = s.json_env(&["queue"], &[FIXED_QUEUE]);
        let targets = &doc["queue"]["running"][0]["targets"];
        targets[0]["waits"].is_string() && targets[1]["waits"].is_string()
    });
    s.keep_free(&lease, "floor", floor);

    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    for name in ["all.one", "all.two"] {
        let wait = &common::target(&doc, name)["start_wait"];
        assert!(wait["waited_ms"].as_u64() >= Some(1_000), "{doc}");
        assert!(wait["why"].as_str().unwrap().contains(LACK), "{doc}");
    }
}

/// Sets the disk floor of the sample's machine.
fn set_floor(s: &Sample, floor: &str) {
    let home = s.home.path().join("fastgate");
    // The usual settings of a sample, which this file takes the place of.
    let text = format!("reserve:\n  disk-floor: {floor}\n");
    std::fs::write(home.join("fastgate.yaml"), text).expect("a floor");
}

/// A sample whose disks have as many bytes left as this file says, once it exists.
/// Its floor is not the default one, which counts as one byte in a test's queue. It is lower, because
/// it counts for the real disk until the file exists.
fn on_a_disk() -> (Sample, std::path::PathBuf) {
    let s = Sample::new();
    set_floor(&s, "3%");
    let left = s.dir.path().join("left");
    (s, left)
}

/// Its tests would fail for want of space, which looks like a fault of the code. It does not wait
/// either, because its wait would free nothing.
#[test]
fn a_run_starts_no_command_on_a_full_disk() {
    let (s, left) = on_a_disk();
    project(&s, &["one"], &["true"]);
    let mut run = s.command();
    run.args(["run", "--only", "tests", "--json"])
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let run = at_recipe(&s, &mut run);
    s.write("left", "1048576");
    // What was read before counts for a second.
    std::thread::sleep(Duration::from_millis(1_100));
    go(&s);
    let out = run.wait_with_output().expect("the run ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 3, "{doc}");
    common::conforms(&s, &["run"], &doc);
    let target = common::target(&doc, "all.one");
    assert_eq!(target["status"], "not_run", "{target}");
    assert!(target["start_wait"].is_null(), "it waited: {target}");
    let said = target["diagnostics"].to_string() + &doc["diagnostics"].to_string();
    assert!(said.contains("FG8037"), "{doc}");
    assert!(
        said.contains("has 1.0 MiB free, and a command starts only with 512.0 MiB"),
        "{doc}"
    );
}

/// A case starts without a check of its own, so that a target of many cases loses no time. The run
/// looks at its disks every five seconds, and the case after that look does not start.
#[test]
fn a_disk_that_fills_up_between_cases_stops_the_next_one() {
    let (s, _) = on_a_disk();
    let (left, second) = (s.home.path().join("left"), s.home.path().join("second"));
    let source = format!(
        r#"
fn case() {{
    if std::path::Path::new({left:?}).exists() {{
        return std::fs::write({second:?}, "").unwrap();
    }}
    std::fs::write({left:?}, "1048576").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5_200));
}}
#[test] fn a() {{ case() }}
#[test] fn b() {{ case() }}
"#
    );
    s.write("src/lib.rs", &source);
    let package = "[package]\nname = 'fills'\nversion = '0.1.0'\nedition = '2024'\n";
    s.write("Cargo.toml", package);
    fixture::lock(s.dir.path(), "fills");
    s.config(&[(
        "boundaries/fills.yaml",
        "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
         test: { unit: { programs: [lib], parallel: false } }\n",
    )]);
    let mut run = s.command();
    run.args(["run", "--only", "tests", "--json"])
        .envs(fixture::tool_homes())
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let out = busy::piped(&mut run).wait_with_output().expect("it ends");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert!(left.exists(), "the first case ran: {doc}");
    assert!(!second.exists(), "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    let said = common::target(&doc, "fills.unit")["diagnostics"].to_string();
    let said = said + &doc["diagnostics"].to_string();
    assert_eq!(said.matches("\"FG8037\"").count(), 1, "{doc}");
    assert_eq!(
        common::target(&doc, "fills.unit")["cases"]["passed"],
        1,
        "{doc}"
    );
}

/// Its workers have yet to claim what they write to, but the run has its threads.
#[test]
fn a_run_whose_workers_start_below_the_disk_floor_goes_on() {
    let (s, left) = on_a_disk();
    project(&s, &["one", "two"], &["true"]);
    let mut run = s.command();
    run.args(["run", "--only", "tests", "--json"])
        .envs([FIXED_QUEUE])
        .env("FG_TEST_DISK_LEFT", &left);
    let run = at_recipe(&s, &mut run);
    // Below the floor of 3 GiB, and above what a command needs.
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

/// The run around it writes to one disk, and the run inside it to a second one as well.
#[test]
fn a_run_inside_another_starts_no_command_when_a_disk_of_its_own_is_full() {
    let (s, left) = on_a_disk();
    let second = s.home.path().join("second");
    std::fs::create_dir(&second).expect("a second disk");
    let all = format!(
        "paths: ['**']\ncustom:\n  one:\n    type: test\n    run: [touch, ran]\n    \
         env: {{ CARGO_TARGET_DIR: {second:?} }}\n"
    );
    s.config(&[("boundaries/all.yaml", &all)]);
    let inner = "printf '1048576 %s' \"$2\" > left; exec \"$1\" run --only tests --json";
    let mut outer = s.command();
    outer
        .args(["queue", "exec", "--memory", "512MiB", "--"])
        .args(["sh", "-c", inner, "sh", env!("CARGO_BIN_EXE_fastgate")])
        .arg(&second)
        .env("FG_TEST_DISK_LEFT", &left);
    let out = busy::piped(&mut outer).wait_with_output().expect("it ends");
    let doc = String::from_utf8_lossy(&out.stdout);
    let said = format!("{doc}{}", common::stderr(&out));
    assert_eq!(code(&out), 3, "{said}");
    let lacks = "second has 1.0 MiB free, and a command starts only with 512.0 MiB";
    assert!(said.contains(lacks), "{said}");
    assert!(!s.dir.path().join("ran").exists(), "{said}");
}

/// The disk falls below the floor in the last moment of a run that takes less time than from one
/// look to the next.
#[test]
fn a_short_run_says_what_it_left_on_a_disk() {
    let (s, left) = on_a_disk();
    let fills = "paths: ['**']\ncustom:\n  \
                 fills: { type: test, run: [sh, -c, echo 1073741824 > left] }\n";
    s.config(&[("boundaries/all.yaml", fills)]);
    let mut run = s.command();
    run.args(["run", "--only", "tests", "--json"])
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
    set_floor(&s, "1KiB");
    project(&s, &["one", "two"], &["true"]);
    let (run, lease) = held(&s, &["run", "--only", "tests", "--json"]);
    // The sample lies in memory, so the run gets the machine's own disk, and a floor that only an
    // empty one keeps.
    let disk = fastgate_queue::disk::Space::read("/".as_ref(), Amount::Count(0).into());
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
    for name in ["all.one", "all.two"] {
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
