//! `run` judges, records and reports; `times` and `plan` read what it recorded and never create a
//! home of their own.

mod live;
mod manager_deadline;
mod modes;

use crate::common;
use crate::common::{Sample, code, stdout};
use serde_json::Value;

#[test]
fn the_retired_cargo_seed_key_has_a_config_diagnostic() {
    let setting = "FASTGATE_SEED_BUILDS";
    let sample = Sample::command_without_repo();
    let (env, env_exit) = sample.json_env(&["run", "t"], &[(setting, "0")]);
    let config = Sample::without_repo(&format!(
        "[target.t]\nrunner = 'command'\ncommand = ['true']\n[target.t.env]\n{setting} = '0'\n"
    ));
    let (file, file_exit) = config.json(&["run", "t"]);
    for (doc, out) in [(env, env_exit), (file, file_exit)] {
        assert_eq!(code(&out), 2, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2013", "{doc}");
        let why = doc["diagnostics"][0]["cause"].as_str().expect("cause");
        assert!(
            why.contains(setting) && why.contains("has been removed"),
            "{doc}"
        );
    }
}

#[test]
fn a_waiting_leaf_reports_its_hold_on_stderr_and_in_the_pass_receipt() {
    let receipt = run_with_project_on_hold(&crate::queue::sample(), &["t"]);
    let waits = &receipt["admission_waits"][receipt["run_id"].as_str().expect("run ID")];
    assert_eq!(waits["target"], "t", "{receipt}");
    assert_project_hold(waits);
    assert_eq!(receipt["cases"]["passed"], 1);
}

#[test]
fn a_held_graph_reports_its_shared_ticket() {
    let sample = crate::queue::sample();
    std::fs::write(
        sample.dir.path().join("fastgate.toml"),
        r#"
[target.first]
runner = "command"
command = ["true"]

[target.second]
runner = "command"
command = ["true"]
"#,
    )
    .expect("two runnable targets");
    let receipt = run_with_project_on_hold(&sample, &["first", "second"]);
    let waits = receipt["admission_waits"].as_object().expect("waits");
    assert_eq!(waits.len(), 1, "{receipt}");
    let wait = &waits[receipt["run_id"].as_str().expect("invocation ID")];
    assert_eq!(wait["target"], "run:targets", "{receipt}");
    assert_project_hold(wait);
    assert_eq!(receipt["cases"]["passed"], 2);
}

fn run_with_project_on_hold(sample: &Sample, names: &[&str]) -> Value {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let out = sample.run(&["queue", "exec", "--edit", "--json", "--", "true"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let exec: Value = serde_json::from_slice(&out.stdout).expect("queue exec receipt");
    let project = exec["exec"]["project"].as_str().expect("the checkout's ID");
    let hold = sample.run(&["queue", "hold", "--project", project]);
    assert_eq!(code(&hold), 0, "{}", stdout(&hold));

    let log = tempfile::NamedTempFile::new_in(sample.dir.path()).expect("progress capture");
    let child = sample
        .command()
        .args(["run", "--json"])
        .args(names)
        .stdout(Stdio::piped())
        .stderr(log.reopen().expect("stderr writer"))
        .spawn()
        .expect("the job coordinator started");
    let end = Instant::now() + Duration::from_secs(15);
    let saw_wait = loop {
        let text = std::fs::read_to_string(log.path()).expect("progress");
        if held_tickets(&text) == 1 {
            break true;
        }
        if Instant::now() >= end {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let released = sample.run(&["queue", "release", "--project", project]);
    let out = child.wait_with_output().expect("the job completed");
    assert_eq!(code(&released), 0, "{}", stdout(&released));
    assert!(saw_wait, "{}", std::fs::read_to_string(log.path()).unwrap());
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    serde_json::from_slice(&out.stdout).expect("stdout contains one receipt")
}

fn held_tickets(text: &str) -> usize {
    text.lines()
        .filter(|line| line.contains("its project is held"))
        .filter_map(|line| line.strip_prefix("fastgate: run ")?.split_once(" waiting"))
        .map(|(run, _)| run)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

fn assert_project_hold(waits: &Value) {
    assert_eq!(
        waits["samples"][0]["reason"],
        serde_json::json!({"kind":"held","by":"project"})
    );
}

/// A project file beside the sample's own, with a passing and a failing command target.
fn with_targets(s: &Sample) -> String {
    let path = s.dir.path().join("two.toml");
    let text = "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n";
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

#[test]
fn a_passing_run_is_recorded_and_times_and_plan_read_it() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(doc["cases"]["passed"], 1);
    assert_eq!(doc["queue"], "machine");

    let (times, out) = s.json(&["times"]);
    assert_eq!(code(&out), 0);
    assert_eq!(times["cases"][0]["case_id"], "t");
    assert_eq!(times["cases"][0]["runs"], 1);

    let (plan, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    let last: &Value = &plan["targets"][0]["last_time"];
    assert_eq!(last["runs"], 1, "{plan}");
}

#[test]
fn a_target_reports_the_source_and_value_of_its_write_charge() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let target = &doc["targets"][0];
    assert!(
        matches!(
            target["write_source"].as_str(),
            Some("getrusage" | "io.stat")
        ),
        "{doc}",
    );
    assert!(target["write_bytes"].is_u64(), "{doc}");
    assert!(target["write_reason"].is_null(), "{doc}");
}

#[test]
fn a_command_receives_its_exact_cpu_grant_alone_and_beside_a_default_leaf() {
    let s = command_width_sample();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[share]
cpu = "4"

[target.wide]
runner = "command"
threads = 3
command = ["sh", "width-proof", "wide"]

[target.default]
runner = "command"
command = ["sh", "width-proof", "default"]
"#,
    )
    .expect("config");
    std::fs::write(
        s.dir.path().join("width-proof"),
        r#"printf '%s' "$FASTGATE_LEASE_THREADS" > "$1""#,
    )
    .expect("command witness");
    let wide = s.dir.path().join("wide");
    for targets in [&["run", "wide"][..], &["run", "wide", "default"][..]] {
        let (doc, out) = s.json(targets);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(std::fs::read_to_string(&wide).unwrap(), "3");
        std::fs::remove_file(&wide).expect("remove this run's width witness");
    }
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("default")).unwrap(),
        "1"
    );
}

#[test]
fn a_command_wider_than_its_project_cap_does_not_start() {
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[share]
cpu = "2"

[target.wide]
runner = "command"
threads = 3
command = ["touch", "started"]
"#,
    )
    .expect("config");
    let (doc, out) = s.json(&["run", "wide"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(!s.dir.path().join("started").exists());
}

fn command_width_sample() -> Sample {
    let s = crate::queue::sample();
    std::fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        crate::queue::GLOBAL,
    )
    .expect("fixture reserve");
    s
}

#[test]
fn a_lone_unset_command_can_use_its_full_project_cap() {
    let s = command_width_sample();
    let config = r#"
[share]
cpu = "2"

[target.t]
runner = "command"
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS > width"]
"#;
    std::fs::write(s.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "2\n"
    );
}

#[test]
fn one_queue_lease_covers_build_and_test() {
    let s = command_width_sample();
    let config = r#"
[share]
cpu = "2"

[step.build]
command = ["sh", "-ec", 'printf "build-lease:%s\nbuild-lease:%s\n" "$FASTGATE_LEASE" "$FASTGATE_LEASE_THREADS"']

[target.t]
runner = "command"
command = ["sh", "lease-proof", "test-lease"]
needs = ["build"]

[target.peer]
runner = "command"
command = ["sh", "lease-proof", "peer-lease"]
needs = ["build"]
"#;
    std::fs::write(s.dir.path().join("fastgate.toml"), config).expect("config");
    std::fs::write(
        s.dir.path().join("lease-proof"),
        r#"set -eu
file="$QUEUE_ROOT/v4/leases/$FASTGATE_LEASE.json"
test -f "$file"
printf '%s\n%s\n%s\n' "$FASTGATE_LEASE" "$FASTGATE_LEASE_THREADS" "$file" > "$1"
"#,
    )
    .expect("lease proof");
    let root = s.runtime().join("fastgate/queue");
    let out = s.run_env(
        &["run", "--json"],
        &[("QUEUE_ROOT", root.to_str().expect("path"))],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let receipt: Value = serde_json::from_slice(&out.stdout).expect("report");
    let build_log = receipt["steps"][0]["log"].as_str().expect("build log");
    let build_log = std::fs::read_to_string(build_log).expect("build log contents");
    let tested = std::fs::read_to_string(s.dir.path().join("test-lease")).expect("test");
    let peer = std::fs::read_to_string(s.dir.path().join("peer-lease")).expect("peer");
    assert_eq!(tested, peer);
    let fields: Vec<_> = build_log
        .lines()
        .filter_map(|line| line.strip_prefix("build-lease:"))
        .collect();
    let tested: Vec<_> = tested.lines().collect();
    assert_eq!(tested.len(), 3, "{tested:?}");
    assert_eq!(fields, tested[..2], "{build_log}");
    assert_eq!(fields[0], receipt["run_id"]);
    assert_eq!(fields[1], "2", "{build_log}");
    let store = crate::common::interrupt::active_store(&root);
    let path = store
        .root()
        .join("leases")
        .join(format!("{}.json", fields[0]));
    assert_eq!(std::path::Path::new(tested[2]), path);
    assert!(matches!(
        store.lease_liveness(&path),
        fastgate_queue::store::Liveness::Dead | fastgate_queue::store::Liveness::Gone
    ));
}

#[test]
fn serial_commands_see_their_own_width_when_they_share_a_wider_lease() {
    let s = command_width_sample();
    let config = r#"
[step.build]
command = ["sh", "-ec", 'echo "build-width:$FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL"']

[target.small]
runner = "command"
threads = 1
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > small-width"]
env.CARGO_BUILD_JOBS = "7"
needs = ["build"]

[target.wide]
runner = "command"
threads = 3
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > wide-width"]
needs = ["build"]
"#;
    std::fs::write(s.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let build_log = doc["steps"][0]["log"].as_str().expect("build log");
    let build_log = std::fs::read_to_string(build_log).expect("build log contents");
    assert!(
        build_log
            .lines()
            .any(|line| line == "build-width:3 3 3 3 3"),
        "{build_log}"
    );
    for (file, expected) in [
        ("small-width", "1 7 1 1 1\n"),
        ("wide-width", "3 3 3 3 3\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(s.dir.path().join(file)).unwrap(),
            expected
        );
    }
}

#[test]
fn a_nested_command_checks_its_width_and_uses_the_verified_enclosing_environment() {
    let s = command_width_sample();
    let config = r#"
[target.t]
runner = "command"
threads = 2
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > width"]
"#;
    std::fs::write(s.dir.path().join("fastgate.toml"), config).unwrap();
    let inner = |held: &str| {
        let out = s.run(&[
            "queue", "exec", "--threads", held, "--memory", "256MiB", "--",
            "sh", "-c",
            "FASTGATE_LEASE_THREADS=91 CARGO_BUILD_JOBS=92 RUST_TEST_THREADS=94 CMAKE_BUILD_PARALLEL_LEVEL=95 CTEST_PARALLEL_LEVEL=96 exec \"$1\" run t --json > \"inner-$2.json\"",
            "sh", env!("CARGO_BIN_EXE_fastgate"), held,
        ]);
        let receipt =
            std::fs::read(s.dir.path().join(format!("inner-{held}.json"))).expect("nested report");
        (serde_json::from_slice::<Value>(&receipt).unwrap(), out)
    };
    let (refused, _) = inner("1");
    assert_eq!(refused["exit_code"], 3, "{refused}");
    assert!(
        refused
            .to_string()
            .contains("needs 2 threads, the enclosing lease holds 1"),
        "{refused}"
    );
    assert!(!s.dir.path().join("width").exists());
    let (passed, out) = inner("3");
    assert_eq!(code(&out), 0, "{passed}");
    assert_eq!(passed["exit_code"], 0, "{passed}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "2 2 2 2 2\n"
    );
}

#[test]
fn a_refused_runner_has_no_build_or_test_and_exits_3() {
    let s = Sample::new();
    let home = s.home.path().join("fastgate");
    std::fs::write(
        home.join("fastgate.toml"),
        format!("{}cpu = '999999'\n", common::fixture::DISK_RESERVE),
    )
    .expect("reserve");
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.build]
command = ["touch", "built"]

[target.t]
runner = "command"
command = ["touch", "tested"]
needs = ["build"]
"#,
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["diagnostics"][0]["code"], "FG8011");
    assert!(
        doc["diagnostics"][0]["cause"]
            .as_str()
            .expect("cause")
            .contains("leaves fastgate nothing")
    );
    for name in ["built", "tested"] {
        assert!(!s.dir.path().join(name).exists(), "{name}");
    }
}

#[test]
fn a_failing_case_exits_1_with_its_cause_and_a_rerun() {
    let s = Sample::new();
    let config = with_targets(&s);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let failures = doc["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 1, "{doc}");
    assert_eq!(failures[0]["case"], "bad");
    // The rerun reads the same project file, and a command target reruns whole.
    let rerun = format!("fastgate run --config {config} bad");
    assert_eq!(failures[0]["rerun"], rerun.as_str());
    let words: Vec<&str> = rerun.split(' ').skip(1).collect();
    let again = s.run(&words);
    assert_eq!(
        code(&again),
        1,
        "the rerun reproduces the failure: {}",
        stdout(&again)
    );
    let codes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FG6010"), "{codes:?}");
}

#[test]
fn nothing_changed_exits_3_and_an_unknown_target_exits_2() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 3);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6026");
    let (doc, out) = s.json(&["run", "tt"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6029");
}

#[test]
fn a_filter_must_match_a_command_targets_name() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--filter", "nope"]);
    assert_eq!(code(&out), 2);
}

#[test]
fn plan_and_times_create_no_home() {
    let s = Sample::without_home();
    for args in [&["plan"][..], &["times"]] {
        let out = s.run(args);
        assert_eq!(code(&out), 0, "{args:?}");
    }
    assert!(
        !s.home.path().join("fastgate").exists(),
        "reading the history created the home"
    );
}

#[test]
fn a_piped_run_shows_no_secret_and_no_colour() {
    let s = Sample::new();
    let path = s.dir.path().join("secret.toml");
    let junit = "<testsuites><testsuite name=\"s\"><testcase classname=\"s\" name=\"leaks\" time=\"0.01\">\
                 <failure message=\"token $API_TOKEN\">token $API_TOKEN</failure>\
                 <system-out>token $API_TOKEN</system-out></testcase>\
                 <testcase classname=\"s\" name=\"named $API_TOKEN\" time=\"0.01\"/></testsuite></testsuites>";
    let script = format!(
        "echo token $API_TOKEN; printf '%s' \"{}\" > \"$FASTGATE_JUNIT\"; exit 1",
        junit.replace('"', "\\\"")
    );
    let text = format!(
        "[target.leak]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", {}]\njunit = true\nbudget = \"30s\"\n",
        toml_string(&script)
    );
    std::fs::write(&path, text).expect("write");
    let secret = "s3cr3t-value-123";
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8")],
        &[("API_TOKEN", secret)],
    );
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let all = format!("{}{}", stdout(&out), common::stderr(&out));
    assert!(
        all.contains("token [redacted]"),
        "the failure shows its masked cause:\n{all}"
    );
    assert!(!all.contains(secret), "the secret was printed:\n{all}");
    assert!(!all.contains('\u{1b}'), "a colour code was printed");
    let logs = walk(&s.home.path().join("fastgate/logs"));
    assert!(
        logs.iter()
            .any(|path| path.extension().is_some_and(|ext| ext == "log"))
    );
    // Every file the run keeps, its report included, and the history.
    for file in &logs {
        let bytes = std::fs::read(file).expect("read");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains(secret),
            "{} holds the secret",
            file.display()
        );
    }
    let (times, _) = s.json(&["times", "leak"]);
    assert!(
        !times.to_string().contains(secret),
        "the history holds the secret: {times}"
    );
    let store = walk(&s.home.path().join("fastgate"));
    for file in store
        .iter()
        .filter(|p| p.to_string_lossy().contains("store"))
    {
        let bytes = std::fs::read(file).expect("read");
        assert!(
            !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "{} holds the secret",
            file.display()
        );
    }
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn the_guard_runs_each_target_in_its_slice_and_off_says_so() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    if !common::guard_off() {
        assert_eq!(doc["targets"][0]["peak_scope"], "cgroup slice", "{doc}");
    }

    let out = s.run_env(&["run", "t", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(doc["targets"][0]["peak_scope"], "none");
    assert!(
        doc["diagnostics"].to_string().contains("FG6031"),
        "a run with the guard off warns: {doc}"
    );

    let out = s.run_env(&["run", "t"], &[("FASTGATE_GUARD", "maybe")]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
}

#[test]
fn a_target_named_twice_runs_once_and_its_run_is_recorded() {
    let s = Sample::command_without_repo();
    let (doc, out) = s.json(&["run", "t", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"].as_array().map(Vec::len), Some(1), "{doc}");
    assert!(
        !doc["diagnostics"].to_string().contains("store"),
        "the history write failed: {doc}"
    );
    let (times, _) = s.json(&["times"]);
    assert_eq!(times["cases"][0]["runs"], 1);
}

#[test]
fn a_filter_over_several_targets_errs_only_when_no_target_has_the_case() {
    let s = Sample::new();
    let config = with_targets(&s);
    let (doc, out) = s.json(&["run", "--config", &config, "--filter", "ok"]);
    assert_eq!(
        code(&out),
        0,
        "the target without the case is not an error: {doc}"
    );
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    let (doc, out) = s.json(&["run", "--config", &config, "--filter", "nowhere"]);
    assert_eq!(code(&out), 2, "{doc}");
}

#[test]
fn a_variable_that_is_not_utf8_does_not_stop_the_run() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = s
        .command()
        .args(["run", "t"])
        .env(
            "ODD_TOKEN",
            std::ffi::OsStr::from_bytes(b"\xff\xfe-not-text"),
        )
        .output()
        .expect("runs");
    assert_eq!(code(&out), 0, "{}", common::stderr(&out));
}

#[test]
fn a_full_run_that_selects_no_target_is_never_a_pass() {
    let s = Sample::new();
    let path = s.dir.path().join("none.toml");
    std::fs::write(
        &path,
        "[target.o]\nrunner = \"command\"\ncommand = [\"true\"]\nselection = \"opt-in\"\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc["diagnostics"].to_string().contains("FG4020"), "{doc}");
}

#[test]
fn a_targets_settings_never_reach_the_guards_own_programs() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let bin = s.dir.path().join(".planted");
    std::fs::create_dir(&bin).expect("mkdir");
    let seen = s.dir.path().join("planted-ran");
    // A `sed` and a `cat` that would answer the check whatever the truth, and say they ran.
    for (name, answer) in [("sed", "/"), ("cat", "0")] {
        let tool = bin.join(name);
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\necho {name} >> '{}'\necho {answer}\n",
                seen.display()
            ),
        )
        .expect("write");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let config = s.dir.path().join("planted.toml");
    std::fs::write(
        &config,
        format!(
            "[target.p]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"[ \\\"$PATH\\\" = '{path}' ] && [ \\\"$MARK\\\" = 'a b' ]\"]\nenv = {{ PATH = \"{path}\", MARK = \"a b\" }}\n"
        ),
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", config.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 0, "the command still gets its settings: {doc}");
    assert_eq!(doc["targets"][0]["peak_scope"], "cgroup slice", "{doc}");
    assert!(
        !seen.exists(),
        "the guard ran the target's {}",
        std::fs::read_to_string(&seen).unwrap_or_default()
    );
}

#[test]
fn target_variables_with_guard_local_names_do_not_change_the_command() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let marker = s.dir.path().join("workload-ran");
    let file = s.dir.path().join("fastgate.toml");
    std::fs::write(
        file,
        format!(
            "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \
             \"test \\\"$n\\\" = 0 && test \\\"$x\\\" = ready && touch '{}'\"]\n\
             [target.t.env]\nn = \"0\"\nx = \"ready\"\n",
            marker.display()
        ),
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(marker.exists(), "the work actually ran");
}

#[test]
fn ignored_changes_record_the_verified_reason_for_zero_targets() {
    let s = Sample::new();
    let dir = s.dir.path();
    let config = dir.join("fastgate.toml");
    std::fs::write(
        &config,
        "[[rule]]\npaths = [\"**/*.md\"]\nignore = true\n\
         [target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("config");
    common::git(dir, &["add", "--", "fastgate.toml"]);
    common::git(dir, &["commit", "-qm", "ignore docs"]);
    std::fs::write(dir.join("note.md"), "ignored\n").expect("note");
    let (doc, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["no_work"], "every_change_ignored");
    assert_eq!(doc["targets"], serde_json::json!([]));
    let out = s.run(&["run", "--changed", "main"]);
    assert!(common::stdout(&out).contains("every changed path was ignored"));
}

#[test]
fn guard_options_cannot_be_taken_from_the_configured_executable() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let config = s.dir.path().join("fastgate.toml");
    std::fs::write(
        &config,
        "[target.t]\nrunner = \"command\"\ncommand = [\"-c\", \"true\"]\n",
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_ne!(code(&out), 0, "{doc}");
    std::fs::write(
        &config,
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n[target.t.env]\nUID = \"1234\"\n",
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
}

#[test]
fn short_marked_secrets_and_argument_url_passwords_stay_out_of_logs() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "printf '%s\\n' \"$SHORT_SECRET\" \"$1\"", "probe", "https://user:argPass9@host"]
wrap = ["sh", "-c", "printf '%s\\n' \"$1\"; shift; exec \"$@\"", "wrap", "https://user:wrapPass8@host"]
env = { SHORT_SECRET = "qZ" }
"#;
    std::fs::write(s.dir.path().join("fastgate.toml"), settings).expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    for secret in ["qZ", "argPass9", "wrapPass8"] {
        assert!(!kept.contains(secret), "an unmasked credential in the log");
    }
    assert!(kept.lines().any(|line| line == "[redacted]"));
    assert_eq!(kept.matches("https://user:[redacted]@host").count(), 2);
}

#[test]
fn every_url_password_in_one_command_argument_stays_out_of_the_log() {
    let sample = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "echo 'https://public.example/some/path' 'https://user:firstPass74@a.example'EMAIL=reader@example.invalid 'https://user:secondPass85@b.example'"]
"#;
    std::fs::write(sample.dir.path().join("fastgate.toml"), settings).expect("config");
    let (doc, out) = sample.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    assert!(!kept.contains("firstPass74") && !kept.contains("secondPass85"));
    assert!(kept.contains("https://public.example/some/path"));
    assert!(kept.contains("https://user:[redacted]@a.example"));
    assert!(kept.contains("https://user:[redacted]@b.example"));
}

#[test]
fn a_url_before_a_shell_separator_and_urls_discovered_in_output_are_masked() {
    let sample = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "echo https://user:configuredPass71@configured.invalid;EMAIL=reader@example.invalid; echo ${UPSTREAM:-https://user:defaultPass82@fallback.invalid}; cat producer-urls.txt"]
"#;
    std::fs::write(sample.dir.path().join("fastgate.toml"), settings).expect("config");
    std::fs::write(
        sample.dir.path().join("producer-urls.txt"),
        "configuredPass71\ndefaultPass82\nfrom the tool: https://user:produced;raw'Pass@produced.invalid\n\
         https://build.example:8443;notify=ops@example.test\n",
    )
    .expect("producer data");
    let (doc, out) = sample.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    assert!(
        !kept.contains("configuredPass71"),
        "configured password retained"
    );
    assert!(
        !kept.contains("produced;raw'Pass"),
        "producer password retained"
    );
    assert!(kept.lines().any(|line| line == "[redacted]"));
    assert!(kept.contains("https://user:[redacted]@configured.invalid"));
    assert!(
        !kept.contains("defaultPass82"),
        "shell default password retained"
    );
    assert!(kept.contains("https://user:[redacted]@fallback.invalid"));
    // A bare endpoint and email assignment can also be a valid userinfo password.
    assert!(kept.contains("https://build.example:[redacted]@example.test"));
    assert!(kept.contains("https://user:[redacted]@produced.invalid"));
}

#[test]
fn a_shell_default_ending_at_a_brace_cannot_hide_a_bare_password() {
    let sample = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "printf '%s' \"$1\" >/dev/null; cat bare-output.txt", "probe", "${UPSTREAM:-https://u:sample@db},${CONTACT:-ops@example.invalid}"]
"#;
    std::fs::write(sample.dir.path().join("fastgate.toml"), settings).expect("config");
    std::fs::write(sample.dir.path().join("bare-output.txt"), "sample\n").expect("bare password");
    let (doc, out) = sample.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    assert!(
        !kept.lines().any(|line| line == "sample"),
        "the log retained the bare password"
    );
    assert!(kept.lines().any(|line| line == "[redacted]"));
}

#[test]
fn a_runner_that_exceeds_its_scratch_cap_is_retired_and_cleaned() {
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[share]
memory = "64MiB"
[target.t]
runner = "command"
junit = true
command = ["sh", "-c", 'dd if=/dev/zero of="$FASTGATE_JUNIT" bs=1M count=8 status=none; sleep 5']
"#,
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("runner scratch memory cap exceeded"),
        "{doc}"
    );
    assert!(
        doc["tmpfs"]["scratch_peak_bytes"].as_u64().expect("sample")
            > doc["tmpfs"]["scratch_limit_bytes"].as_u64().expect("cap"),
        "{doc}"
    );
    let root = common::scratch_runtime(s.home.path()).join("fastgate/scratch");
    assert!(
        std::fs::read_dir(root)
            .expect("scratch root")
            .all(|entry| !entry.expect("entry").file_type().expect("type").is_dir()),
        "{doc}"
    );
}

#[test]
fn a_leaf_worker_requires_a_verified_enclosing_run_lease() {
    let s = Sample::new();
    let plan = serde_json::json!({
        "worker": "target",
        "plan": {
            "selection": ["t"],
            "target": "t",
            "registration": {"run": "not-a-grant", "seq": 1},
            "coordinator": {
                "run": "not-a-grant",
                "supervisor": fastgate_queue::machine::procs::this_process().unwrap(),
            },
            "run": "leaf",
            "threads": 1,
            "logs": "private"
        }
    })
    .to_string();
    let out = s.run_env(&["__run", &plan, "run", "t", "--json"], &[]);
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["document"]["ok"], false);
}

#[test]
fn a_direct_target_holds_one_lease_through_its_result() {
    let s = Sample::new();
    let root = s.runtime().join("fastgate/queue");
    let live = root.join("v4/leases");
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[target.t]
runner = "command"
command = ["sh", "-c", 'test -f "$LEDGER/$FASTGATE_LEASE.json"']
"#,
    )
    .unwrap();
    let out = s.run_env(
        &["run", "t", "--json"],
        &[("LEDGER", live.to_str().unwrap())],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let run = report["run_id"].as_str().unwrap();
    assert_eq!(report["targets"][0]["status"], "passed");
    let ledger = crate::common::interrupt::active_store(&root);
    assert_eq!(
        ledger
            .state(&fastgate_queue::RunId::new(run).unwrap())
            .unwrap(),
        None
    );
    assert!(!root.join(format!("v4/job-{run}.json")).exists());
}

#[test]
fn independent_targets_share_one_charged_lease_and_combine_their_results() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let s = Sample::new();
    let root = s.dir.path();
    std::fs::write(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "2"

[target.first]
runner = "command"
command = ["sh", "-c", 'printf "%s" "$FASTGATE_LEASE" > first-lease; until test -f release; do sleep .02; done']

[target.second]
runner = "command"
command = ["sh", "-c", 'printf "%s" "$FASTGATE_LEASE" > second-lease; until test -f release; do sleep .02; done']
"#,
    )
    .unwrap();
    let mut child = s
        .command()
        .env(crate::common::LIGHT_JOBS.0, crate::common::LIGHT_JOBS.1)
        .args(["run", "first", "second", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(root.join("first-lease").is_file() && root.join("second-lease").is_file()) {
        assert!(
            child.try_wait().unwrap().is_none(),
            "a target ended before the overlap barrier"
        );
        assert!(Instant::now() < deadline, "the targets did not overlap");
        std::thread::sleep(Duration::from_millis(10));
    }
    let store = fastgate_queue::Store::at(&s.runtime().join("fastgate/queue")).unwrap();
    let scan = store.scan().unwrap();
    let charged: Vec<_> = scan
        .leases
        .iter()
        .filter(|live| live.lease.grant.threads != 0)
        .collect();
    assert_eq!(charged.len(), 1);
    let run = charged[0].lease.run().to_string();
    std::fs::write(root.join("release"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();

    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"][0]["name"], "first");
    assert_eq!(doc["targets"][1]["name"], "second");
    assert_eq!(doc["cases"]["passed"], 2);
    let first = std::fs::read_to_string(s.dir.path().join("first-lease")).unwrap();
    let second = std::fs::read_to_string(s.dir.path().join("second-lease")).unwrap();
    assert_eq!(first, run);
    assert_eq!(second, run);
    assert_eq!(doc["run_id"], run);
    let run_dir = std::path::Path::new(doc["run_dir"].as_str().unwrap());
    for target in doc["targets"].as_array().unwrap() {
        let log = std::path::Path::new(target["log"].as_str().unwrap());
        assert!(
            log.starts_with(run_dir) && log.is_file(),
            "{}",
            log.display()
        );
    }
}

#[test]
fn selecting_two_consumers_does_not_repeat_their_shared_prepare() {
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.seed]
command = ["sh", "-c", 'printf good > "$FASTGATE_RUN_DIR/seed"']

[target.first]
runner = "command"
needs = ["seed"]
command = ["sh", "-c", 'printf broken > "$FASTGATE_RUN_DIR/seed"']

[target.second]
runner = "command"
needs = ["seed"]
command = ["sh", "-c", 'test "$(cat "$FASTGATE_RUN_DIR/seed")" = good']
"#,
    )
    .unwrap();
    let (doc, out) = s.json(&["run", "first", "second"]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    assert_eq!(doc["steps"].as_array().unwrap().len(), 1);
    assert_eq!(doc["targets"][1]["status"], "failed");
}

#[test]
fn independent_leaves_refuse_a_changed_command_under_the_same_names() {
    changed_recipe(
        "[target.second]\nrunner = \"command\"\ncommand = [\"touch\", \"ran-changed\"]\n",
    );
}

#[test]
fn independent_leaves_refuse_a_new_shared_prepare_under_the_same_names() {
    changed_recipe(
        r#"
[step.seed]
command = ["touch", "ran-changed"]

[target.second]
runner = "command"
needs = ["seed"]
command = ["true"]
"#,
    );
}

fn changed_recipe(replacement: &str) {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let s = Sample::new();
    let root = s.dir.path();
    let config = root.join("fastgate.toml");
    let first = r#"
[share]
cpu = "1"

[target.first]
runner = "command"
timeout = "30s"
command = ["sh", "-c", 'touch first-started; until test -e continue; do sleep 0.01; done']
"#;
    std::fs::write(
        &config,
        format!("{first}\n[target.second]\nrunner = \"command\"\ncommand = [\"false\"]\n"),
    )
    .unwrap();
    let mut child = s
        .command()
        // Keep the checkout CPU share as the barrier between these leaves.
        .env("FG_TEST_COLD_MEMORY_MIB", "512")
        .args(["run", "first", "second", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while s.queue_entries("leases").next().is_none() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "first leaf exited before admission"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while !root.join("first-started").exists() {
        assert!(child.try_wait().unwrap().is_none(), "first leaf exited");
        assert!(
            Instant::now() < deadline,
            "first leaf did not reach its barrier"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let first = if replacement.contains("[step.seed]") {
        first.replace("runner = ", "needs = [\"seed\"]\nrunner = ")
    } else {
        first.to_owned()
    };
    std::fs::write(&config, format!("{first}\n{replacement}")).unwrap();
    std::fs::write(root.join("continue"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(!root.join("ran-changed").exists());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_changed_recipe_report(&report);
}

fn assert_changed_recipe_report(report: &Value) {
    assert_eq!(report["ok"], false);
    assert_eq!(report["targets"].as_array().unwrap().len(), 2, "{report}");
    assert_eq!(report["targets"][0]["name"], "first");
    assert_eq!(report["targets"][0]["status"], "passed", "{report}");
    assert_eq!(report["targets"][1]["name"], "second");
    assert_eq!(report["targets"][1]["state"], "unjudged");
    assert!(report["targets"][1]["cases"].is_null());
    assert_eq!(report["next"][0], "fastgate run second");
}

#[test]
fn interrupting_a_queued_leaf_stops_it_while_the_holder_stays() {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let s = Sample::new();
    let root = s.dir.path();
    std::fs::write(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "1"

[target.t]
runner = "command"
command = ["touch", "leaf-ran"]
timeout = "30s"
"#,
    )
    .unwrap();
    let live = s.runtime().join("fastgate/queue");
    std::fs::create_dir_all(live.parent().unwrap()).unwrap();
    let ledger = fastgate_queue::Store::at(&live).unwrap();
    let mut holder = s
        .command()
        .args([
            "queue", "exec", "--threads", "1", "--memory", "256MiB", "--run", "holder", "--",
            "sh", "-c",
            "touch holder-ready; until test -e holder-go; do test -d \"$PWD\" || exit 88; sleep 0.01; done",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let holder_lease = ledger.lease_path(&fastgate_queue::RunId::new("holder").unwrap());
    while !holder_lease.exists() {
        assert!(
            holder.try_wait().unwrap().is_none(),
            "holder exited before admission"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let admitted = Instant::now();
    while !root.join("holder-ready").exists() {
        assert!(
            admitted.elapsed() < Duration::from_secs(20),
            "holder payload"
        );
        assert!(holder.try_wait().unwrap().is_none(), "holder exited early");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut queued = s
        .command()
        .args(["run", "t", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let suffix = format!("-{}", queued.id());
    let run = loop {
        assert!(
            queued.try_wait().unwrap().is_none(),
            "the leaf never queued"
        );
        if let Some(id) = s.queue_entries("tickets").find_map(|entry| {
            entry
                .path()
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| stem.ends_with(&suffix))
                .map(str::to_owned)
        }) {
            break id;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let pidfd = pidfd_open(Pid::from_child(&queued), PidfdFlags::empty()).unwrap();
    pidfd_send_signal(pidfd, Signal::INT).unwrap();
    let sent = Instant::now();
    while queued.try_wait().unwrap().is_none() && sent.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let was_prompt = queued.try_wait().unwrap().is_some() && holder.try_wait().unwrap().is_none();
    std::fs::write(root.join("holder-go"), "").unwrap();
    assert!(holder.wait().unwrap().success());
    let out = queued.wait_with_output().unwrap();
    assert!(was_prompt, "interrupt was deferred until the holder left");
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    assert!(!root.join("leaf-ran").exists());
    let run = fastgate_queue::RunId::new(&run).unwrap();
    assert_eq!(ledger.state(&run).unwrap(), None);
    assert!(!ledger.root().join(format!("job-{run}.json")).exists());
}
