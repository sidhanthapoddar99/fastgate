//! Exercise the built-in Rust runner through the CLI.

use crate::common::{self, Sample, commit, fixture, write_script};
use serde_json::Value;
use std::fs;

mod borrowed;
mod cancelled;
#[cfg(target_os = "linux")]
mod left;
#[cfg(target_os = "linux")]
mod listing;
#[cfg(target_os = "linux")]
mod pooled;
mod reporting;
#[cfg(unix)]
mod supervisor_reason;
mod tested;
mod timed;
mod unbuilt;
mod width;
#[cfg(target_os = "linux")]
mod wrapped;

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
    crate::common::write_project(dir.join("fastgate.toml"), TARGET)
        .expect("default runner configuration");
    commit(dir, "fork fixture");
    sample
}

/// `names.len()` cases that each use `hundredths` of a second of CPU, read from the kernel's own
/// count for the case process, so a busy machine stretches their wall time and never their CPU.
fn burning(hundredths: u32, names: &[&str]) -> String {
    let source = r#"
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}
fn burn() {
    let mut x = 0_u64;
    while cpu_ticks() < HUNDREDTHS {
        for i in 0..100_000 { x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(i)); }
    }
}
"#;
    let cases: String = names
        .iter()
        .map(|name| format!("#[test] fn {name}() {{ burn(); }}\n"))
        .collect();
    source.replace("HUNDREDTHS", &hundredths.to_string()) + &cases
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
fn one_process_per_case_and_ignored_selection() {
    let sample = project(
        r#"fn check_pid() {
            let pid = std::process::id();
            std::fs::OpenOptions::new().write(true).create_new(true)
                .open(format!("case-{pid}")).expect("each case runs in its own process");
        }
        #[test] fn passes() { check_pid(); }
        #[test] fn fails() { check_pid(); panic!("fixture panic"); }
        #[test] #[ignore] fn ignored() { check_pid(); }"#,
    );
    let report = run(&sample, 1);
    assert_tool(&report);
    let cases = &report["targets"][0]["cases"];
    assert_eq!(cases["passed"], 1);
    assert_eq!(cases["failed"], 1);
    assert_eq!(cases["skipped"], 1);
    assert_eq!(report["failures"][0]["case"], "fork-fixture fails");
}

fn assert_tool(report: &Value) {
    assert!(
        report["targets"][0]["tool"]
            .as_str()
            .is_some_and(|tool| tool.starts_with("fastgate rust")),
        "{report}"
    );
}

#[test]
fn failure_output_keeps_the_whole_assertion_and_both_streams() {
    let sample = project(
        r#"#[test]
        fn fails() {
            println!("fixture stdout");
            eprintln!("fixture stderr");
            assert_eq!(1, 2, "first\nsecond\nthird\nfourth\nfifth\nsixth\nseventh\neighth");
        }"#,
    );
    let doc = run(&sample, 1);
    assert_tool(&doc);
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
fn native_runner_passes_hyphenated_sibling_binary_variables() {
    let sample = project("");
    let dir = sample.dir.path();
    fs::write(dir.join("src/main.rs"), "fn main() {}").expect("sibling binary");
    fs::create_dir(dir.join("tests")).expect("integration directory");
    fs::write(
        dir.join("tests/binary_env.rs"),
        r#"#[test]
        fn binary_environment() {
            let cargo = std::env::var_os("CARGO_BIN_EXE_fork-fixture").expect("Cargo binary path");
            assert!(std::path::Path::new(&cargo).is_file());
        }"#,
    )
    .expect("integration test");
    crate::common::write_project(
        dir.join("fastgate.toml"),
        "[target.rust]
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
fn a_nested_test_binary_cannot_interrupt_the_outer_verdict() {
    let sample = project(
        r#"#[test] fn runs_another_harness() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "child", "--ignored"])
                .status().unwrap();
            assert!(status.success());
        }
        #[test] #[ignore] fn child() {}"#,
    );
    let result = run(&sample, 0);
    assert_eq!(result["cases"]["passed"], 1, "{result}");
    assert_eq!(result["cases"]["skipped"], 1, "{result}");
}

#[cfg(unix)]
#[test]
fn the_case_wrapper_runs_once_for_each_case_and_skips_discovery() {
    let sample = project(
        "#[test] fn a() {}
#[test] fn b() {}",
    );
    let root = sample.dir.path();
    let wrapper = root.join("case-wrapper");
    write_script(
        &wrapper,
        "#!/bin/sh
printf 'case\\n' >> case-launches
exec \"$@\"
",
    );
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!("{TARGET}case-wrap = ['./case-wrapper']\n"),
    )
    .unwrap();

    let result = run(&sample, 0);
    assert_eq!(result["cases"]["passed"], 2, "{result}");
    assert_eq!(
        fs::read_to_string(root.join("case-launches")).unwrap(),
        "case\ncase\n",
    );
}

#[test]
fn an_early_exit_zero_does_not_supply_a_test_verdict() {
    let sample = project("#[test] fn no_result() { std::process::exit(0); }");
    let report = run(&sample, 3);
    assert_eq!(report["cases"]["passed"], 0, "{report}");
}

#[cfg(unix)]
#[test]
fn a_missing_libtest_witness_is_could_not_run_even_when_the_harness_exits_zero() {
    let sample = project("#[test] fn passes() {}");
    let root = sample.dir.path();
    let wrapper = root.join("without-verdict-witness");
    write_script(
        &wrapper,
        r#"#!/bin/sh
remaining=$#
while [ "$remaining" -gt 0 ]; do
    if [ "$1" = --logfile ]; then
        shift 2
        remaining=$((remaining - 2))
    else
        word=$1
        shift
        set -- "$@" "$word"
        remaining=$((remaining - 1))
    fi
done
exec "$@"
"#,
    );
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!("{TARGET}case-wrap = ['./without-verdict-witness']\n"),
    )
    .unwrap();

    let report = run(&sample, 3);
    assert_eq!(report["cases"]["passed"], 0, "{report}");
    assert_eq!(report["cases"]["failed"], 0, "{report}");
    let report = report.to_string();
    assert!(
        report.contains("did not write the --logfile verdict witness"),
        "{report}"
    );
    assert!(report.contains("test result: ok"), "{report}");
}

#[cfg(target_os = "linux")]
#[test]
fn native_runner_cases_share_the_target_scope_and_keep_its_lease() {
    let sample = project(
        r#"
        #[test]
        fn a() {
            snap("case-a");
            let gate = std::env::var_os("FIXTURE_GATE").unwrap();
            let out = std::process::Command::new(gate).args(["run", "inner", "--json"])
                .output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            assert_eq!(std::fs::read_to_string("nested-lease").unwrap(),
                std::env::var("FASTGATE_LEASE").unwrap());
        }
        #[test]
        fn b() { snap("case-b"); }
        fn snap(case: &str) {
            std::fs::copy("/proc/self/cgroup", case).unwrap();
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let (_, fields) = stat.rsplit_once(')').unwrap();
            std::fs::write(format!("{case}.group"), fields.split_whitespace().nth(2).unwrap()).unwrap();
        }
        "#,
    );
    let config = sample.dir.path().join("fastgate.toml");
    let mut body = crate::common::project_text(&config).unwrap();
    body.push_str(
        r#"
[target.inner]
runner = "command"
command = ["/bin/sh", "-c", "printf '%s' \"$FASTGATE_LEASE\" > nested-lease"]
"#,
    );
    crate::common::write_project(&config, body).unwrap();
    let gate = env!("CARGO_BIN_EXE_fastgate");
    let result = run_with(&sample, 0, &[("FIXTURE_GATE", gate)]);
    assert_tool(&result);
    let membership = |name| {
        let text = fs::read_to_string(sample.dir.path().join(name)).unwrap();
        std::path::PathBuf::from(text.trim().strip_prefix("0::").unwrap())
    };
    let a = membership("case-a");
    let b = membership("case-b");
    assert_eq!(a, b, "both groups inherit the target allocation");
    let group = |name| fs::read_to_string(sample.dir.path().join(name)).unwrap();
    assert_ne!(group("case-a.group"), group("case-b.group"));
}

#[test]
fn native_runner_reports_case_timeout_without_switching_runners() {
    let sample = project("#[test] fn blocked() { loop { std::thread::park(); } }");
    let config = sample.dir.path().join("fastgate.toml");
    let body = crate::common::project_text(&config).unwrap();
    crate::common::write_project(config, body.replace("budget = '30s'", "budget = '100ms'"))
        .unwrap();
    let out = run_output(&sample, &[]);
    let result: Value = serde_json::from_slice(&out.stdout).expect("JSON run receipt");
    assert_tool(&result);
    assert_eq!(result["cases"]["selected"], 1, "{result}");
    let case = &result["failures"][0];
    assert_eq!(case["case"], "fork-fixture blocked", "{result}");
    assert_eq!(case["why"], "timed_out", "{result}");
    let unjudged = common::assert_timeout(&result, common::code(&out), "fork-fixture blocked");
    let diagnostic = if unjudged { "FG6023" } else { "FG6010" };
    let errors: Vec<_> = result["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|note| note["severity"] == "error")
        .map(|note| note["code"].as_str())
        .collect();
    assert_eq!(errors, [Some(diagnostic)], "{result}");
}

#[cfg(target_os = "linux")]
#[test]
fn native_runner_attributes_a_detached_descendant_to_its_own_case() {
    check_detached_lock("");
}

#[cfg(target_os = "linux")]
#[test]
fn native_runner_still_fails_a_detached_survivor_when_a_pipe_holder_also_leaks() {
    check_detached_lock("Command::new(\"/bin/sleep\").arg(\"600\").spawn().unwrap();");
}

#[cfg(target_os = "linux")]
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
            let deadline = Instant::now() + Duration::from_secs(30);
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
    crate::common::write_project(&config, format!("{TARGET}parallel = false\n")).unwrap();

    let result = run(&sample, 1);
    assert_tool(&result);
    assert_eq!(result["targets"][0]["cases"]["failed"], 1);
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
    assert_eq!(
        result["failures"][0]["case"],
        "fork-fixture a_leaves_the_lock_held"
    );
    let log = result["targets"][0]["log"].as_str().expect("target log");
    let output = fs::read_to_string(log).unwrap();
    assert!(output.contains("a_leaves_the_lock_held"), "{output}");
}

#[test]
fn module_selection_requires_every_requested_ignored_group() {
    let sample = project(
        r#"
        mod selected {
            #[test] #[ignore] fn one() {}
            #[test] fn ordinary() { panic!("not ignored") }
            mod nested { #[test] #[ignore] fn two() {} }
        }
        mod selected_more { #[test] #[ignore] fn outside() { panic!("outside") } }
        mod other { #[test] #[ignore] fn three() {} }
    "#,
    );
    let select = |path: &str| {
        let text =
            format!("{TARGET}run-ignored = 'only'\ncase-prefixes = ['selected::', '{path}::']\n");
        common::write_project(sample.dir.path().join("fastgate.toml"), text).unwrap();
    };
    select("other");
    let full = run(&sample, 0);
    assert_eq!(full["cases"]["passed"], 3, "{full:#}");
    select("absent");
    let missed = run(&sample, 3);
    assert_eq!(missed["cases"]["passed"], 0, "{missed:#}");
    assert!(missed.to_string().contains("absent::"));
}
