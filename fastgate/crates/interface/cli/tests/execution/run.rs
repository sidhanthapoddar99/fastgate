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
fn a_waiting_leaf_reports_its_admission_on_stderr_and_in_the_pass_receipt() {
    let receipt = run_with_full_queue(&crate::queue::sample(), &["t"]);
    let waits = &receipt["admission_waits"][receipt["run_id"].as_str().expect("run ID")];
    assert_eq!(waits["target"], "t", "{receipt}");
    assert_thread_wait(waits);
    assert_eq!(receipt["cases"]["passed"], 1);
}

#[test]
fn a_waiting_graph_reports_its_shared_ticket() {
    let sample = crate::queue::sample();
    crate::common::write_project(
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
    let receipt = run_with_full_queue(&sample, &["first", "second"]);
    let waits = receipt["admission_waits"].as_object().expect("waits");
    assert_eq!(waits.len(), 1, "{receipt}");
    let wait = &waits[receipt["run_id"].as_str().expect("invocation ID")];
    assert_eq!(wait["target"], "run:targets", "{receipt}");
    assert_thread_wait(wait);
    assert_eq!(receipt["cases"]["passed"], 2);
}

fn run_with_full_queue(sample: &Sample, names: &[&str]) -> Value {
    let mut command = sample.command();
    let out = after_a_wait(sample, command.args(["run", "--json"]).args(names), || ());
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    serde_json::from_slice(&out.stdout).expect("stdout contains one receipt")
}

/// How `command`, a run, ends when it had to wait for the machine, and `meanwhile` was done then.
pub(super) fn after_a_wait(
    sample: &Sample,
    command: &mut std::process::Command,
    meanwhile: impl FnOnce(),
) -> std::process::Output {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let mut full = crate::queue::fill(sample);

    let log = tempfile::NamedTempFile::new().expect("progress capture");
    let child = command
        .stdout(Stdio::piped())
        .stderr(log.reopen().expect("stderr writer"))
        .spawn()
        .expect("the job coordinator started");
    let end = Instant::now() + Duration::from_secs(15);
    let saw_wait = loop {
        let text = std::fs::read_to_string(log.path()).expect("progress");
        if waiting_tickets(&text) == 1 {
            break true;
        }
        if Instant::now() >= end {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    meanwhile();
    let cancelled = sample.run(&["queue", "cancel", "full"]);
    assert_eq!(code(&cancelled), 0, "{}", stdout(&cancelled));
    assert_eq!(full.ends(Duration::from_secs(10)), Some(3));
    let out = child.wait_with_output().expect("the job completed");
    assert!(saw_wait, "{}", std::fs::read_to_string(log.path()).unwrap());
    out
}

fn waiting_tickets(text: &str) -> usize {
    text.lines()
        .filter_map(|line| line.strip_prefix("fastgate: run ")?.split_once(" waiting"))
        .map(|(run, _)| run)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

fn assert_thread_wait(waits: &Value) {
    assert_eq!(waits["samples"][0]["reason"]["kind"], "threads");
}

/// A project file beside the sample's own, with a passing and a failing command target.
fn with_targets(s: &Sample) -> String {
    let path = s.dir.path().join("two.toml");
    let text = "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n";
    crate::common::write_project(&path, text).expect("write");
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
fn a_command_gets_the_whole_run_alone_and_the_rest_beside_a_default_leaf() {
    let s = crate::queue::sample();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[share]
cpu = "4"

[target.wide]
runner = "command"
parallel = true
command = ["sh", "width-proof", "wide"]

[target.default]
runner = "command"
command = ["sh", "width-proof", "default"]
"#,
    )
    .expect("config");
    s.write(
        "width-proof",
        r#"printf '%s' "$FASTGATE_LEASE_THREADS" > "$1""#,
    );
    let wide = s.dir.path().join("wide");
    for (targets, width) in [
        (&["run", "wide"][..], "4"),
        (&["run", "wide", "default"][..], "3"),
    ] {
        let (doc, out) = s.json(targets);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(std::fs::read_to_string(&wide).unwrap(), width);
        std::fs::remove_file(&wide).expect("remove this run's width witness");
    }
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("default")).unwrap(),
        "1"
    );
}

#[test]
fn a_command_ceiling_can_exceed_the_project_grant() {
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[share]
cpu = "2"

[target.wide]
runner = "command"
parallel = true
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS > width"]
"#,
    )
    .expect("config");
    let (doc, out) = s.json_env(&["run", "wide"], &[common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "2\n"
    );
}

#[test]
fn command_ceilings_share_the_grant_between_ready_targets() {
    let s = crate::queue::sample();
    let mut config = String::from("[share]\ncpu = '8'\n");
    for name in ["first", "second"] {
        config.push_str(&format!(
            r#"
[target.{name}]
runner = "command"
parallel = true
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS > {name}"]
"#
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), &config).unwrap();
    let (doc, out) = s.json_env(&["run", "--no-cache"], &[common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    for target in doc["targets"].as_array().unwrap() {
        assert_eq!(target["in_run_queue_reason"], "setup", "{target}");
    }
    for name in ["first", "second"] {
        assert_eq!(
            std::fs::read_to_string(s.dir.path().join(name)).unwrap(),
            "4 4\n"
        );
    }
}

#[test]
fn a_lone_unset_command_can_use_its_full_project_cap() {
    let s = crate::queue::sample();
    let config = r#"
[share]
cpu = "2"

[target.t]
runner = "command"
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS > width"]
"#;
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "2\n"
    );
}

#[test]
fn one_queue_lease_covers_build_and_test() {
    let s = crate::queue::sample();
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
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
    std::fs::write(
        s.dir.path().join("lease-proof"),
        r#"set -eu
file="$QUEUE_ROOT/v5/leases/$FASTGATE_LEASE.json"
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
    assert_eq!(fields.len(), 2, "{build_log}");
    assert_eq!(fields[0], tested[0], "{build_log}");
    assert_eq!(
        tested[1], "1",
        "each concurrent worker receives its own thread"
    );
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
    let s = crate::queue::sample();
    let config = r#"
[share]
cpu = "4"

[step.build]
outputs = ["built"]
command = ["sh", "-ec", 'touch built; echo "build-width:$FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL"']

[target.small]
runner = "command"
parallel = false
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > small-width"]
env.CARGO_BUILD_JOBS = "7"
needs = ["build"]

[target.wide]
runner = "command"
parallel = true
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > wide-width"]
needs = ["build"]
"#;
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let build_log = doc["steps"][0]["log"].as_str().expect("build log");
    let build_log = std::fs::read_to_string(build_log).expect("build log contents");
    assert!(
        build_log
            .lines()
            .any(|line| line == "build-width:4 4 4 4 4"),
        "{build_log}"
    );
    for (file, expected) in [
        ("small-width", "1 7 1 1 1\n"),
        ("wide-width", "4 4 4 4 4\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(s.dir.path().join(file)).unwrap(),
            expected
        );
    }
}

#[test]
fn a_nested_command_checks_its_width_and_uses_the_verified_enclosing_environment() {
    let s = crate::queue::sample();
    let config = r#"
[target.t]
runner = "command"
parallel = true
command = ["sh", "-c", "echo $FASTGATE_LEASE_THREADS $CARGO_BUILD_JOBS $RUST_TEST_THREADS $CMAKE_BUILD_PARALLEL_LEVEL $CTEST_PARALLEL_LEVEL > width"]
"#;
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).unwrap();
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
    let (narrow, out) = inner("1");
    assert_eq!(code(&out), 0, "{narrow}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "1 1 1 1 1\n"
    );
    let (passed, out) = inner("3");
    assert_eq!(code(&out), 0, "{passed}");
    assert_eq!(passed["exit_code"], 0, "{passed}");
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width")).unwrap(),
        "3 3 3 3 3\n"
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
    crate::common::write_project(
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
    assert_eq!(doc["queue"], "none", "a run of no target asks no queue");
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
    crate::common::write_project(&path, text).expect("write");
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
fn several_filters_run_the_cases_of_each_and_a_text_no_target_takes_is_an_error() {
    let s = Sample::new();
    let path = s.dir.path().join("three.toml");
    let text = "[target.alpha]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.beta]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.gamma]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    crate::common::write_project(&path, text).expect("write");
    let config = path.to_str().expect("UTF-8");
    let run = |texts: &[&str]| {
        let mut args = vec!["run", "--config", config];
        texts
            .iter()
            .for_each(|text| args.extend(["--filter", text]));
        s.json(&args)
    };
    let (doc, out) = run(&["alpha", "beta"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(
        doc["cases"]["passed"], 2,
        "both texts' cases ran in one run: {doc}"
    );
    let (doc, out) = run(&["alpha"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "one text runs as before: {doc}");
    let (doc, out) = run(&["alpha", "nowhere"]);
    assert_eq!(
        code(&out),
        2,
        "a text that took no case stops the run: {doc}"
    );
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    let said = doc["diagnostics"].to_string();
    assert!(
        said.contains("FG6030") && said.contains("`nowhere`"),
        "{doc}"
    );
    assert!(
        !said.contains("`alpha` matches"),
        "only the text no target took is named: {doc}"
    );
    let (doc, out) = run(&["nowhere", "never"]);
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
    crate::common::write_project(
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
        crate::common::write_script(
            &tool,
            &format!(
                "#!/bin/sh\necho {name} >> '{}'\necho {answer}\n",
                seen.display()
            ),
        );
    }
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let config = s.dir.path().join("planted.toml");
    crate::common::write_project(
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
    crate::common::write_project(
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
fn guard_options_cannot_be_taken_from_the_configured_executable() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let config = s.dir.path().join("fastgate.toml");
    crate::common::write_project(
        &config,
        "[target.t]\nrunner = \"command\"\ncommand = [\"-c\", \"true\"]\n",
    )
    .expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_ne!(code(&out), 0, "{doc}");
    crate::common::write_project(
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
command = ["sh", "-c", "printf '%s\\n' \"$SHORT_SECRET\" \"$1\"; cat bare-output.txt", "probe", "https://user:argPass9@host"]
wrap = ["sh", "-c", "printf '%s\\n' \"$1\"; shift; exec \"$@\"", "wrap", "https://user:wrapPass8@host"]
env = { SHORT_SECRET = "qZ" }
"#;
    crate::common::write_project(s.dir.path().join("fastgate.toml"), settings).expect("config");
    // Without its URL, a password is known only from the command line.
    s.write("bare-output.txt", "argPass9\nwrapPass8\n");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 0, "{doc}");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    let kept = std::fs::read_to_string(log).expect("read");
    for secret in ["qZ", "argPass9", "wrapPass8"] {
        assert!(!kept.contains(secret), "an unmasked credential in the log");
    }
    assert_eq!(kept.lines().filter(|line| *line == "[redacted]").count(), 3);
    assert_eq!(kept.matches("https://user:[redacted]@host").count(), 2);
}

#[test]
fn a_runner_that_exceeds_its_scratch_cap_is_retired_and_cleaned() {
    let s = Sample::new();
    crate::common::write_project(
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
    let root = s.scratch();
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
            "job": {
                "selection": ["t"],
                "target": "t",
                "registration": {"run": "not-a-grant", "seq": 1},
                "coordinator": {
                    "run": "not-a-grant",
                    "supervisor": fastgate_queue::machine::procs::this_process().unwrap(),
                },
                "run": "leaf",
                "threads": 1,
                "builds": { "Disk": "no budget" },
                "allowance": { "memory": 1u64 << 30, "most": null },
                "logs": { "invocation": [1, 1] },
                "seen": { "found": [], "settled": [] }
            },
            "task": { "leaf": {} }
        }
    })
    .to_string();
    s.write("plan.json", &plan);
    let file = s.dir.path().join("plan.json");
    let file = file.to_str().unwrap();
    let out = s.run_env(&["__run", file, "run", "t", "--json"], &[]);
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["document"]["ok"], false);
    let said = doc.to_string();
    assert!(said.contains("enclosing lease"), "{said}");
}

#[test]
fn a_direct_target_holds_one_lease_through_its_result() {
    let s = Sample::new();
    let root = s.runtime().join("fastgate/queue");
    let live = root.join("v5/leases");
    crate::common::write_project(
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
            .state(&fastgate_base::RunId::new(run).unwrap())
            .unwrap(),
        None
    );
}

#[test]
fn independent_targets_share_one_charged_lease_and_combine_their_results() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let s = Sample::new();
    let root = s.dir.path();
    crate::common::write_project(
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
    crate::common::write_project(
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
    crate::common::write_project(&config, format!("{first}\n{replacement}")).unwrap();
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
    use std::time::Duration;

    let s = crate::queue::sample();
    let full = crate::queue::fill(&s);
    let root = s.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[target.t]
runner = "command"
command = ["touch", "leaf-ran"]
timeout = "30s"
"#,
    )
    .unwrap();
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
    let out = crate::common::interrupt::output_within(
        queued,
        Duration::from_secs(4),
        "interrupt was deferred until the holder left",
    );
    let holder = crate::queue::queue(&s)["running"][0].clone();
    drop(full);
    assert_eq!(holder["run"], "full", "{holder}");
    assert_eq!(holder["holder_alive"], true, "{holder}");
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    assert!(!root.join("leaf-ran").exists());
    let ledger = fastgate_queue::Store::at(&s.runtime().join("fastgate/queue")).unwrap();
    let run = fastgate_base::RunId::new(&run).unwrap();
    assert_eq!(ledger.state(&run).unwrap(), None);
    assert!(!ledger.root().join(format!("job-{run}.json")).exists());
}

#[test]
fn in_run_queue_separates_waiting_for_threads_from_idle_cpu() {
    let s = crate::queue::sample();
    let config = ["first", "second"]
        .map(|name| {
            format!("[target.{name}]\nrunner = 'command'\ncommand = ['true']\nparallel = true\n")
        })
        .concat();
    let config = format!("[share]\ncpu = '1'\n{config}");
    common::write_project(s.dir.path().join("fastgate.toml"), &config).unwrap();
    let (doc, out) = s.json_env(&["run", "--no-cache"], &[common::FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    let targets = doc["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    let mut starts = Vec::new();
    for target in targets {
        assert_eq!(target["idle_ms"], target["waiting_ms"], "{target}");
        let delay = target["in_run_queue_ms"].as_u64().expect("start delay");
        starts.push((delay, &target["in_run_queue_reason"]));
    }
    starts.sort_by_key(|(delay, _)| *delay);
    assert_eq!(starts[0].1, "setup", "{doc}");
    assert_eq!(starts[1].1, "threads", "{doc}");
    let log = std::fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
    assert!(
        log.contains("in-run queue") && log.contains("threads"),
        "{log}"
    );
}

/// A command of one thread starts beside a wide build, because a build holds no slot.
/// Once the build retires, the run gives back every thread the command does not hold, while the
/// command still runs.
#[test]
fn a_narrow_tail_returns_unused_threads_once_the_wide_build_retires() {
    let s = crate::queue::sample();
    std::fs::create_dir_all(s.runtime().join("fastgate")).unwrap();
    let store = fastgate_queue::Store::at(&s.runtime().join("fastgate/queue")).unwrap();
    // The tail waits until the run has narrowed to the thread it holds, then copies the lease record.
    common::cargo::write_workspace(
        s.dir.path(),
        &[("one", "[lib]\ndoctest=false\n", "#[test] fn works() {}")],
    );
    common::cargo::generate_lockfile(s.dir.path());
    let config = format!(
        r#"
[share]
cpu = "8"

[target.first]
runner = "rust"
manifest = "Cargo.toml"
packages = ["one"]
parallel = true

[target.tail]
runner = "command"
command = ["sh", "-c", 'for i in $(seq 600); do grep -q "\"remaining_threads\":1[,}}]" "$1/$FASTGATE_LEASE.run" && break; sleep 0.1; done; cat "$1/$FASTGATE_LEASE.run" > charge', "sh", {}]
parallel = false
"#,
        toml_string(store.root().join("leases").to_str().unwrap())
    );
    common::write_project(s.dir.path().join("fastgate.toml"), &config).unwrap();
    let out = s
        .kept_command()
        .envs([common::FIXED_QUEUE])
        .args(["run", "--no-cache", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = common::document(&out);
    assert_eq!(exit, 0, "{} {}", doc["diagnostics"], doc["failures"]);
    let record: Value =
        serde_json::from_slice(&std::fs::read(s.dir.path().join("charge")).unwrap()).unwrap();
    assert_eq!(record["remaining_threads"], 1, "{record}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}

/// Once the shared step and the target beside it have both ended, in either order, the run
/// charges only for the two one-thread targets that need the step. On eight threads the step holds
/// four and the target beside it the other four. Each order waits on the other's marks: the step
/// ends once the run settled the target, which waits until the step read the charge, or the target once
/// both consumers started. Each consumer then waits,
/// for at most a minute, until the record says two threads, and copies it.
#[test]
fn the_run_stops_charging_for_the_shared_steps_once_they_end() {
    for step_first in [false, true] {
        let s = crate::queue::sample();
        std::fs::create_dir_all(s.runtime().join("fastgate")).unwrap();
        let store = fastgate_queue::Store::at(&s.runtime().join("fastgate/queue")).unwrap();
        let leases = toml_string(store.root().join("leases").to_str().unwrap());
        // The step that ends last waits until the run's charge, as the step first saw it, narrowed
        // once the target beside it settled. The target waits until the step has read the charge,
        // because a step that starts after the target settled would wait for a change that never
        // comes.
        let (step, beside) = if step_first {
            (
                "true",
                "until [ -e a.started ] && [ -e b.started ]; do sleep 0.02; done",
            )
        } else {
            (
                r#"r() { grep -o "\"remaining_threads\":[0-9]*" "$1/$FASTGATE_LEASE.run"; }; first=$(r "$1"); touch step.read; until [ -e beside.done ] && [ "$(r "$1")" != "$first" ]; do sleep 0.02; done"#,
                "until [ -e step.read ]; do sleep 0.02; done",
            )
        };
        // A consumer that ends returns its thread, so each one stays until the other has read.
        let consumer = |name: &str, other: &str| {
            format!(
                r#"
[target.{name}]
runner = "command"
needs = ["prep"]
parallel = false
command = ["sh", "-c", 'touch {name}.started; until [ -e beside.done ]; do sleep 0.02; done; for i in $(seq 600); do grep -q "\"remaining_threads\":2[,}}]" "$1/$FASTGATE_LEASE.run" && break; sleep 0.1; done; cat "$1/$FASTGATE_LEASE.run" > {name}.charge; touch {name}.read; until [ -e {other}.read ]; do sleep 0.02; done', "sh", {leases}]
"#
            )
        };
        let config = format!(
            r#"[share]
cpu = "8"

[step.prep]
timeout = "60s"
command = ["sh", "-c", '{step}', "sh", {leases}]

[target.beside]
runner = "command"
parallel = true
timeout = "60s"
command = ["sh", "-c", '{beside}; touch beside.done']
{}{}"#,
            consumer("a", "b"),
            consumer("b", "a")
        );
        common::write_project(s.dir.path().join("fastgate.toml"), &config).unwrap();
        let out = s
            .kept_command()
            .envs([common::FIXED_QUEUE])
            .args(["run", "--no-cache", "--json"])
            .output()
            .unwrap();
        let (doc, exit) = common::document(&out);
        assert_eq!(exit, 0, "{} {}", doc["diagnostics"], doc["failures"]);
        for name in ["a", "b"] {
            let record: Value = serde_json::from_slice(
                &std::fs::read(s.dir.path().join(format!("{name}.charge"))).unwrap(),
            )
            .unwrap();
            let order = if step_first {
                "step first"
            } else {
                "step last"
            };
            assert_eq!(record["remaining_threads"], 2, "{order}, {name}: {record}");
        }
    }
}
