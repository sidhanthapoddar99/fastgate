//! Exercise the built-in Rust runner through the CLI.

use super::rust_pool::boundary;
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
mod timed;
mod unbuilt;
mod width;
#[cfg(target_os = "linux")]
mod wrapped;

/// What the tests of [`project`] take.
const LIB: &str = "programs: [lib], case-limit: 30s";

/// A committed package with the check `rust.unit`.
pub(super) fn project(source: &str) -> Sample {
    project_at(Sample::new(), source)
}

fn project_at(sample: Sample, source: &str) -> Sample {
    package(&sample, source);
    unit(&sample, LIB);
    commit(sample.dir.path(), "fork fixture");
    sample
}

/// Makes `rust.unit` the one check of the project, with these keys in its group.
fn unit(sample: &Sample, keys: &str) {
    let rust = boundary(&format!("unit: {{ {keys} }}"));
    sample.config(&[("boundaries/rust.yaml", &rust)]);
}

fn package(sample: &Sample, source: &str) {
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

fn command(sample: &Sample) -> (std::process::Command, tempfile::TempDir) {
    let (mut command, runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    command
        .args(["run", "--no-fail-fast", "rust.unit", "--json"])
        .envs([common::LIGHT_JOBS]);
    (command, runtime)
}

fn run_output(sample: &Sample, extra: &[(&str, &str)]) -> std::process::Output {
    let (mut command, _runtime) = command(sample);
    command
        .envs(extra.iter().copied())
        .output()
        .expect("the binary runs")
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

/// Each case has its own process and its own verdict. A case that starts its own test binary again
/// prints a second verdict, which counts for nothing.
#[test]
fn one_process_per_case_with_its_own_verdict_and_whole_failure() {
    let sample = project(
        r#"fn check_pid() {
            let pid = std::process::id();
            std::fs::OpenOptions::new().write(true).create_new(true)
                .open(format!("case-{pid}")).expect("each case runs in its own process");
        }
        #[test] fn passes() { check_pid(); }
        #[test] fn fails() {
            check_pid();
            println!("fixture stdout");
            eprintln!("fixture stderr");
            assert_eq!(1, 2, "first\nsecond\nthird\nfourth\nfifth\nsixth\nseventh\neighth");
        }
        #[test] #[ignore] fn ignored() { check_pid(); }
        #[test] fn runs_another_harness() {
            check_pid();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ignored", "--ignored"])
                .status().unwrap();
            assert!(status.success());
        }"#,
    );
    let report = run(&sample, 1);
    assert_tool(&report);
    let cases = &report["targets"][0]["cases"];
    assert_eq!(cases["passed"], 2, "{report}");
    assert_eq!(cases["failed"], 1, "{report}");
    assert_eq!(cases["skipped"], 1, "{report}");
    assert_eq!(report["failures"][0]["case"], "fork-fixture fails");
    keeps_the_whole_failure(&report);
}

fn assert_tool(report: &Value) {
    assert!(
        report["targets"][0]["tool"]
            .as_str()
            .is_some_and(|tool| tool.starts_with("fastgate rust")),
        "{report}"
    );
}

/// The log and the report keep a whole failure, with its assertion and both of its streams.
fn keeps_the_whole_failure(doc: &Value) {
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
    unit(&sample, "programs: [tests], case-limit: 30s");
    common::git(dir, &["add", "-A"]);
    common::git(
        dir,
        &["commit", "-qm", "add sibling binary integration test"],
    );

    let result = run(&sample, 0);
    assert_eq!(result["targets"][0]["cases"]["passed"], 1);
}

#[cfg(unix)]
#[test]
fn a_missing_libtest_witness_is_could_not_run_even_when_the_harness_exits_zero() {
    let sample = project("#[test] fn passes() {}");
    let root = sample.dir.path();
    let wrapper = root.join("without-verdict-witness");
    write_script(
        &wrapper,
        // It carries no supervisor, so it starts for each case and sees the words of its harness.
        r#"#!/bin/sh
case " $* " in *'__fastgate-native-cases'*) exit 9 ;; esac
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
    unit(
        &sample,
        &format!("{LIB}, wrap: ['./without-verdict-witness']"),
    );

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
fn native_runner_cases_share_the_scope_of_their_check_and_keep_its_lease() {
    let sample = project(
        r#"
        #[test]
        fn a() {
            snap("case-a");
            let gate = std::env::var_os("FIXTURE_GATE").unwrap();
            let out = std::process::Command::new(gate).args(["run", "rust.inner", "--json"])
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
    let rust = boundary(&format!("unit: {{ {LIB} }}"))
        + r#"
custom:
  inner:
    type: check
    run: [/bin/sh, -c, "printf '%s' \"$FASTGATE_LEASE\" > nested-lease"]
"#;
    sample.config(&[("boundaries/rust.yaml", &rust)]);
    let gate = env!("CARGO_BIN_EXE_fastgate");
    let result = run_with(&sample, 0, &[("FIXTURE_GATE", gate)]);
    assert_tool(&result);
    let membership = |name| {
        let text = fs::read_to_string(sample.dir.path().join(name)).unwrap();
        std::path::PathBuf::from(text.trim().strip_prefix("0::").unwrap())
    };
    let a = membership("case-a");
    let b = membership("case-b");
    assert_eq!(a, b, "both groups inherit the allocation of the check");
    let group = |name| fs::read_to_string(sample.dir.path().join(name)).unwrap();
    assert_ne!(group("case-a.group"), group("case-b.group"));
}

#[test]
fn native_runner_reports_case_timeout_without_switching_runners() {
    let sample = project("#[test] fn blocked() { loop { std::thread::park(); } }");
    unit(&sample, "programs: [lib], case-limit: 100ms");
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
            let deadline = Instant::now() + Duration::from_secs(300);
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
    unit(&sample, &format!("{LIB}, parallel: false"));

    let result = run_with(&sample, 1, &[common::SHORT_RETIREMENT]);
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
        let only = format!("ignored: only, only: ['selected::', '{path}::']");
        unit(&sample, &format!("{LIB}, {only}"));
    };
    select("other");
    let full = run(&sample, 0);
    assert_eq!(full["cases"]["passed"], 3, "{full:#}");
    select("absent");
    let missed = run(&sample, 3);
    assert_eq!(missed["cases"]["passed"], 0, "{missed:#}");
    assert!(missed.to_string().contains("absent::"));
}

#[cfg(unix)]
#[test]
fn runner_changed() {
    let sample = project(
        r#"#[test] fn through_runner() { assert!(std::env::var_os("RUNNER_FAIL").is_none()); }"#,
    );
    let root = sample.dir.path();
    write_script(
        &root.join("wrap"),
        "#!/bin/sh\necho \"$1\" >> calls\nexec env RUNNER_FAIL=yes \"$@\"\n",
    );
    sample.write(
        ".cargo/config.toml",
        "[target.'cfg(unix)']\nrunner = ['./wrap']\n",
    );
    commit(root, "configure the test runner");
    let cargo = std::process::Command::new("cargo")
        .args(["test", "--locked", "--lib"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(common::code(&cargo), 101, "{cargo:?}");
    assert!(common::stdout(&cargo).contains("through_runner ... FAILED"));
    let report = run(&sample, 1);
    assert_eq!(report["targets"][0]["cases"]["failed"], 1, "{report}");
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 4, "Cargo, two lists and one case");
}

#[cfg(unix)]
#[test]
fn runner_changed_by_triple_then_environment() {
    let out = std::process::Command::new("rustc")
        .arg("-vV")
        .output()
        .unwrap();
    let version = String::from_utf8(out.stdout).unwrap();
    let host = version
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .unwrap();
    let sample =
        project(r#"#[test] fn started() { assert_eq!(std::env::var("VIA").unwrap(), "env"); }"#);
    sample.write(
        ".cargo/config.toml",
        &format!(
            "[target.'cfg(unix)']\nrunner = 'false'\n[target.{host}]\nrunner = 'env VIA=triple'\n"
        ),
    );
    commit(sample.dir.path(), "set both runners");
    let name = format!(
        "CARGO_TARGET_{}_RUNNER",
        host.to_uppercase().replace('-', "_")
    );
    run_with(&sample, 0, &[(&name, "env VIA=env")]);
    let report = run(&sample, 1);
    assert_eq!(report["targets"][0]["cases"]["failed"], 1, "{report}");
}

#[test]
fn the_inventory_names_a_case_that_no_group_selects() {
    let sample = project(
        "#[test] fn chosen() {}\n#[test] fn missed() {}\n#[test] #[ignore] fn pending() {}",
    );
    let selected = format!("unit: {{ {LIB}, except: [missed] }}");
    for (other, missing) in [
        ("", true),
        ("\nslow: { only: [missed], when: asked }", false),
    ] {
        let groups = boundary(&format!("{selected}{other}"));
        sample.config(&[("boundaries/rust.yaml", &groups)]);
        let doc = run(&sample, 0);
        let text = doc["diagnostics"].to_string();
        assert_eq!(text.contains("FG2069"), missing, "{doc}");
        if missing {
            assert!(text.contains("missed"), "{text}");
            assert!(!text.contains("pending"), "{text}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_recipe_input_explains_the_whole_multi_package_run() {
    let stage = "run: [cp, page.txt, built.txt]\nreads: [page.txt]\nwrites: [built.txt]\n";
    let source = "#[test] fn it() {}";
    for packages in ["one, two", "one"] {
        let group = format!("unit: {{ packages: [{packages}], recipes: [assets] }}");
        let sample = super::rust_pool::workspace_of(
            &[
                ("boundaries/rust.yaml", &boundary(&group)),
                ("recipes/assets.yaml", stage),
            ],
            &[("one", source), ("two", source)],
        );
        sample.write("page.txt", "old");
        sample.write(".gitignore", "/target\n/built.txt\n");
        commit(sample.dir.path(), "a recipe");
        sample.write("page.txt", "new");
        for verb in ["plan", "run"] {
            let (doc, exit) = fixture::run_json(
                sample.dir.path(),
                &sample.home.path().join("fastgate"),
                &[verb, "--changed", "HEAD", "--json"],
                &[common::LIGHT_JOBS],
            );
            assert_eq!(exit, 0, "{doc}");
            let hint = doc["wide_selection"].as_str().unwrap_or_default();
            if packages == "one" {
                assert!(hint.is_empty(), "{hint}");
            } else {
                assert!(
                    hint.contains("page.txt") && hint.contains("assets"),
                    "{doc}"
                );
                assert!(verb == "plan" || hint.contains("2 tests"), "{hint}");
            }
        }
    }
}
