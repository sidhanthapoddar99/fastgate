//! Exercise the embedded runner through the same CLI used with external nextest.

use crate::common::{self, Sample, fixture};
use serde_json::Value;
use std::fs;

mod borrowed;
mod cancelled;
mod fence;
mod presubmit;
mod recording;

const TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n";

pub(super) fn project(source: &str) -> Sample {
    project_at(Sample::new(), source)
}

fn project_at(sample: Sample, source: &str) -> Sample {
    let dir = sample.dir.path();
    fs::create_dir(dir.join("src")).expect("source directory");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = 'fork-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::write(dir.join("src/lib.rs"), source).expect("source");
    fs::write(dir.join(".gitignore"), "/target\n").expect("ignore Cargo outputs");
    fixture::lock(dir, "fork-fixture");
    fs::write(dir.join("fastgate.toml"), TARGET).expect("default runner configuration");
    common::git(dir, &["add", "-A"]);
    common::git(dir, &["commit", "-qm", "fork fixture"]);
    sample
}

fn settings(sample: &Sample, runner: &str) {
    fs::write(
        sample.dir.path().join("fastgate.toml"),
        format!("[defaults]\nrust-runner = '{runner}'\n{TARGET}"),
    )
    .expect("runner configuration");
}

fn run(sample: &Sample, expected: i32) -> Value {
    run_with(sample, expected, &[])
}

fn run_output(sample: &Sample, extra: &[(&str, &str)]) -> std::process::Output {
    let vars: Vec<_> = [common::LIGHT_JOBS]
        .into_iter()
        .chain(extra.iter().copied())
        .collect();
    fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &["run", "--no-fail-fast", "rust", "--json"],
        &vars,
    )
}

fn run_with(sample: &Sample, expected: i32, extra: &[(&str, &str)]) -> Value {
    let out = run_output(sample, extra);
    assert_eq!(
        common::code(&out),
        expected,
        "{}\n{}",
        common::stdout(&out),
        common::stderr(&out)
    );
    serde_json::from_slice(&out.stdout).expect("JSON run receipt")
}

#[test]
fn embedded_nextest_agrees_on_pass_failure_and_ignore() {
    let sample = project(
        "#[test] fn passes() {}\n         #[test] fn fails() { panic!(\"fixture panic\"); }\n         #[test] #[ignore] fn ignored() {}\n",
    );
    let fork = run(&sample, 1);
    assert_eq!(fork["targets"][0]["tool"], "fastgate nextest 0.9.152");
    settings(&sample, "nextest");
    let external = run(&sample, 1);

    assert_eq!(fork["targets"][0]["cases"], external["targets"][0]["cases"]);
    assert_eq!(fork["targets"][0]["cases"]["passed"], 1);
    assert_eq!(fork["targets"][0]["cases"]["failed"], 1);
    assert_eq!(fork["targets"][0]["cases"]["skipped"], 1);
    assert_eq!(fork["failures"][0]["case"], external["failures"][0]["case"]);
    assert_eq!(
        fork["failures"][0]["status"],
        external["failures"][0]["status"]
    );
}

#[test]
fn bundled_failure_output_keeps_the_whole_assertion_and_both_streams() {
    let sample = project(
        r#"#[test]
        fn fails() {
            println!("fixture stdout");
            eprintln!("fixture stderr");
            assert_eq!(1, 2, "first\nsecond\nthird\nfourth\nfifth\nsixth\nseventh\neighth");
        }"#,
    );
    let doc = run(&sample, 1);
    assert!(
        doc["targets"][0]["tool"]
            .as_str()
            .unwrap()
            .starts_with("fastgate nextest")
    );
    let log = std::path::Path::new(doc["log"]["path"].as_str().unwrap());
    let run_log = fs::read_to_string(log).expect("run.log");
    let report = fs::read_to_string(log.with_file_name("report.json")).expect("report.json");
    let saved: Value = serde_json::from_str(&report).unwrap();
    let full = saved["failure_output"]["cases"][0]["text"]
        .as_str()
        .unwrap_or_default();
    for marker in [
        "first\nsecond\nthird\nfourth\nfifth\nsixth\nseventh\neighth",
        "fixture stdout",
        "fixture stderr",
    ] {
        assert!(run_log.contains(marker), "missing {marker:?} in {run_log}");
        assert!(full.contains(marker), "missing {marker:?} in {report}");
    }
    // The target's log keeps a whole failure once, as it ended; the final report adds nothing.
    let target = doc["targets"][0]["log"].as_str().expect("target log");
    let target = fs::read_to_string(target).expect("the target's log");
    assert_eq!(target.matches("fixture stdout").count(), 1, "{target}");
    assert!(!target.contains("from the final report"), "{target}");
}

#[test]
fn embedded_nextest_passes_hyphenated_sibling_binary_variables() {
    let sample = project("");
    let dir = sample.dir.path();
    fs::write(dir.join("src/main.rs"), "fn main() {}").expect("sibling binary");
    fs::create_dir(dir.join("tests")).expect("integration directory");
    fs::write(
        dir.join("tests/binary_env.rs"),
        r#"#[test]
        fn binary_environment() {
            let cargo = std::env::var_os("CARGO_BIN_EXE_fork-fixture").expect("Cargo binary path");
            for key in ["NEXTEST_BIN_EXE_fork-fixture", "NEXTEST_BIN_EXE_fork_fixture"] {
                assert_eq!(std::env::var_os(key).as_ref(), Some(&cargo), "{key}");
            }
            assert!(std::path::Path::new(&cargo).is_file());
        }"#,
    )
    .expect("integration test");
    fs::write(
        dir.join("fastgate.toml"),
        "[defaults]
rust-runner = 'fastgate'
[target.rust]
runner = 'rust'
tests = true
budget = '30s'
",
    )
    .expect("target configuration");
    common::git(dir, &["add", "-A"]);
    common::git(
        dir,
        &["commit", "-qm", "add sibling binary integration test"],
    );

    let result = run(&sample, 0);
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
}

#[test]
fn embedded_nextest_and_external_nextest_reject_a_signalled_case() {
    let sample = project(
        "#[test] fn signalled() {\n            std::process::Command::new(\"/bin/kill\")\n                .args([\"-TERM\", &std::process::id().to_string()])\n                .status().expect(\"signal\");\n        }\n",
    );
    let bundled = run(&sample, 1);
    assert_eq!(bundled["targets"][0]["tool"], "fastgate nextest 0.9.152");
    settings(&sample, "nextest");
    let external = run(&sample, 1);
    assert_eq!(
        bundled["failures"][0]["status"],
        external["failures"][0]["status"]
    );
}

#[test]
fn embedded_nextest_cases_share_the_target_scope_and_keep_its_lease() {
    let sample = project(
        r#"
        #[test]
        fn a() {
            std::fs::copy("/proc/self/cgroup", "case-a").unwrap();
            let gate = std::env::var_os("FIXTURE_GATE").unwrap();
            let out = std::process::Command::new(gate).args(["run", "inner", "--json"])
                .output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            assert_eq!(std::fs::read_to_string("nested-lease").unwrap(),
                std::env::var("FASTGATE_LEASE").unwrap());
        }
        #[test]
        fn b() { std::fs::copy("/proc/self/cgroup", "case-b").unwrap(); }
        "#,
    );
    let config = sample.dir.path().join("fastgate.toml");
    let mut body = fs::read_to_string(&config).unwrap();
    body.push_str(
        r#"
[target.inner]
runner = "command"
command = ["/bin/sh", "-c", "printf '%s' \"$FASTGATE_LEASE\" > nested-lease"]
"#,
    );
    fs::write(&config, body).unwrap();
    let gate = env!("CARGO_BIN_EXE_fastgate");
    let result = run_with(&sample, 0, &[("FIXTURE_GATE", gate)]);
    assert_eq!(result["targets"][0]["tool"], "fastgate nextest 0.9.152");
    let membership = |name| {
        let text = fs::read_to_string(sample.dir.path().join(name)).unwrap();
        std::path::PathBuf::from(text.trim().strip_prefix("0::").unwrap())
    };
    let a = membership("case-a");
    let b = membership("case-b");
    assert_ne!(a, b);
    let scope = a.parent().expect("a case has an enclosing scope");
    assert_eq!(
        scope.extension().and_then(|ext| ext.to_str()),
        Some("scope")
    );
    assert_eq!(Some(scope), b.parent());
}

#[test]
fn unsupported_native_start_uses_external_nextest_before_running_cases() {
    let sample =
        project("#[test] fn once() { std::fs::write(\"proof\", b\"external\").unwrap(); }");
    let out = std::process::Command::new("rustc")
        .arg("-vV")
        .output()
        .unwrap();
    assert!(out.status.success());
    let version = String::from_utf8(out.stdout).unwrap();
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let config = sample.dir.path().join(".cargo");
    fs::create_dir(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[build]\ntarget = '{host}'\n"),
    )
    .unwrap();
    let result = run(&sample, 0);
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
    assert!(
        result["targets"][0]["tool"]
            .as_str()
            .unwrap()
            .starts_with("cargo-nextest ")
    );
    assert_eq!(
        fs::read(sample.dir.path().join("proof")).unwrap(),
        b"external"
    );
}

#[test]
fn embedded_nextest_reports_case_timeout_without_switching_runners() {
    let sample = project("#[test] fn blocked() { loop { std::thread::park(); } }");
    let config = sample.dir.path().join("fastgate.toml");
    let body = fs::read_to_string(&config).unwrap();
    fs::write(config, body.replace("budget = '30s'", "budget = '100ms'")).unwrap();
    let out = run_output(&sample, &[]);
    let result: Value = serde_json::from_slice(&out.stdout).expect("JSON run receipt");
    assert_eq!(
        result["targets"][0]["tool"], "fastgate nextest 0.9.152",
        "{result}"
    );
    assert_eq!(result["cases"]["selected"], 1, "{result}");
    let case = &result["failures"][0];
    assert_eq!(case["case"], "fork-fixture blocked", "{result}");
    assert_eq!(case["why"], "timed_out", "{result}");
    let (exit, diagnostic) = match case["status"].as_str() {
        Some("failed") => (1, "FG6010"),
        Some("unjudged") => {
            assert_eq!(result["machine"]["over_full"], true, "{result}");
            (3, "FG6023")
        }
        _ => panic!("the stopped case has no timeout verdict: {result}"),
    };
    assert_eq!(common::code(&out), exit, "{result}");
    let errors: Vec<_> = result["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|note| note["severity"] == "error")
        .map(|note| note["code"].as_str())
        .collect();
    assert_eq!(errors, [Some(diagnostic)], "{result}");
}

#[test]
fn embedded_nextest_reaps_an_orphan_before_its_case_exits() {
    let sample = project(
        r#"#[test]
        fn observes_orphan_retirement() {
            use std::{path::PathBuf, process::Command, thread, time::{Duration, Instant}};
            let child = Command::new("/bin/sh")
                .args(["-c", "sleep 0.05 </dev/null >/dev/null 2>&1 & echo $!"])
                .output().unwrap();
            assert!(child.status.success());
            let pid = String::from_utf8(child.stdout).unwrap();
            let process = PathBuf::from("/proc").join(pid.trim());
            let deadline = Instant::now() + Duration::from_secs(3);
            while process.try_exists().unwrap() {
                assert!(Instant::now() < deadline, "orphan {pid} persisted");
                thread::sleep(Duration::from_millis(10));
            }
        }"#,
    );
    let result = run(&sample, 0);
    assert_eq!(result["targets"][0]["tool"], "fastgate nextest 0.9.152");
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
}

#[test]
fn embedded_nextest_keeps_a_leak_note_and_honors_the_projects_policy() {
    let sample = project(
        r#"#[test]
        fn leaks_a_child() {
            std::process::Command::new("/bin/sleep")
                .arg("600").spawn().expect("descendant");
        }"#,
    );
    let passed = run(&sample, 0);
    assert_eq!(passed["targets"][0]["cases"]["passed"], 1);
    let log = passed["targets"][0]["log"].as_str().expect("target log");
    assert!(
        fs::read_to_string(log)
            .expect("retained target log")
            .contains("leaks_a_child: leaked a descendant or output handle; retirement verified")
    );

    let config = sample.dir.path().join(".config");
    fs::create_dir(&config).expect("nextest config directory");
    fs::write(
        config.join("nextest.toml"),
        "[profile.default]\nleak-timeout = { period = '100ms', result = 'fail' }\n",
    )
    .expect("strict leak policy");
    let failed = run(&sample, 1);
    assert_eq!(failed["targets"][0]["cases"]["failed"], 1);
    assert_eq!(failed["targets"][0]["cases"]["unjudged"], 0);
}

#[test]
fn embedded_nextest_attributes_a_detached_descendant_to_its_own_case() {
    check_detached_lock("");
}

#[test]
fn embedded_nextest_still_fails_a_detached_survivor_when_a_pipe_holder_also_leaks() {
    check_detached_lock("Command::new(\"/bin/sleep\").arg(\"600\").spawn().unwrap();");
}

fn check_detached_lock(pipe_holder: &str) {
    let sample = project(
        &r#"
        use std::{fs, process::{Command, Stdio}, thread, time::{Duration, Instant}};

        fn lock_available() -> bool {
            Command::new("/usr/bin/flock")
                .args(["-n", "case.lock", "/bin/true"])
                .status().unwrap().success()
        }

        #[test]
        fn a_leaves_the_lock_held() {
            Command::new("/usr/bin/setsid")
                .args(["/usr/bin/flock", "case.lock", "/bin/sh", "-c",
                    "printf ready > ready; until [ -e release ]; do /bin/sleep 0.01; done"])
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .spawn().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !fs::exists("ready").unwrap() {
                assert!(Instant::now() < deadline, "background lock was not ready");
                thread::yield_now();
            }
            assert!(!lock_available());
            // PIPE_HOLDER
        }

        #[test]
        fn b_can_take_the_lock() {
            let available = lock_available();
            fs::write("release", b"stop").unwrap();
            assert!(available, "the preceding case still owns the lock");
        }
        "#
        .replace("// PIPE_HOLDER", pipe_holder),
    );
    let config = sample.dir.path().join("fastgate.toml");
    fs::write(&config, format!("{TARGET}threads = 1\n")).unwrap();

    let result = run(&sample, 1);
    assert_eq!(result["targets"][0]["tool"], "fastgate nextest 0.9.152");
    assert_eq!(result["targets"][0]["cases"]["failed"], 1);
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
    assert_eq!(
        result["failures"][0]["case"],
        "fork-fixture a_leaves_the_lock_held"
    );
    let log = result["targets"][0]["log"].as_str().expect("target log");
    assert!(fs::read_to_string(log).unwrap().contains(
        "a_leaves_the_lock_held: leaked a descendant or output handle; retirement verified"
    ));
}
