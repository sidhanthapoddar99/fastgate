//! Real Cargo builds a run's Rust targets of one workspace with one call, and each target keeps
//! its own verdict.

use crate::common::{Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;

const TARGETS: &str = "
[target.alpha]
runner = 'rust'
packages = ['alpha']
[target.beta]
runner = 'rust'
packages = ['beta']
[target.gamma]
runner = 'rust'
packages = ['gamma']
";

/// A workspace of three tested crates. `beta` turns on `dep`'s `extra` feature, so `alpha` sees
/// it only when it builds with its group. `alpha` expects it when `expect-extra` exists.
fn workspace(rust: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), format!("{rust}{TARGETS}")).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['dep', 'alpha', 'beta', 'gamma']\n",
    )
    .expect("workspace");
    let crates = [
        (
            "dep",
            "[features]\nextra = []\n",
            "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n",
        ),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            r#"#[test]
fn features() {
    let expected = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("expect-extra").exists();
    assert_eq!(dep::extra(), expected);
}
"#,
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            "#[test]\nfn beta() { assert!(dep::extra()); }\n",
        ),
        ("gamma", "", "#[test]\nfn gamma() {}\n"),
    ];
    for (name, extra, source) in crates {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("src")).expect("crate folder");
        fs::write(
            folder.join("Cargo.toml"),
            format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
        )
        .expect("crate manifest");
        fs::write(folder.join("src/lib.rs"), source).expect("crate source");
    }
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo");
    assert!(lock.status.success(), "{lock:?}");
    sample
}

/// A `cargo` that records each test build it is asked for, in `calls`.
fn recording(tools: &Path) -> String {
    let calls = tools.join("calls");
    fs::write(&calls, "").expect("call log");
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            echo "$*" >> '{}'
        fi
    done
fi
"#,
            calls.display()
        ),
    )
}

fn calls(tools: &Path) -> Vec<String> {
    fs::read_to_string(tools.join("calls"))
        .expect("call log")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The packages one recorded call names with `-p`.
fn packages(call: &str) -> Vec<&str> {
    let words: Vec<&str> = call.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "-p")
        .map(|pair| pair[1])
        .collect()
}

fn run(sample: &Sample, targets: &[&str], path: &str) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(targets.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &args,
        &[("PATH", path)],
    );
    let doc =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {}", stdout(&out)));
    (doc, code(&out))
}

fn target<'a>(doc: &'a Value, name: &str) -> &'a Value {
    doc["targets"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == name))
        .unwrap_or_else(|| panic!("no row for {name}: {doc}"))
}

fn expect_extra(sample: &Sample) {
    fs::write(sample.dir.path().join("alpha/expect-extra"), "").expect("marker");
}

#[test]
fn three_targets_of_one_workspace_make_one_cargo_build() {
    let sample = workspace("");
    expect_extra(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    for name in ["alpha", "beta", "gamma"] {
        let row = target(&doc, name);
        assert_eq!(row["status"], "passed", "{doc}");
        assert_eq!(row["cases"]["passed"], 1, "{doc}");
        assert_eq!(row["rust_build"], "group", "{doc}");
    }
}

/// Leaves `gamma` broken and `alpha` indifferent to features, because a group build that stops at
/// `gamma` may or may not have reached `alpha` before the target builds alone.
fn break_gamma(sample: &Sample) {
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/src/lib.rs"), "#[test]\nfn alpha() {}\n").expect("neutral");
}

#[test]
fn a_broken_crate_of_an_unselected_member_leaves_the_selected_targets_green() {
    let sample = workspace("");
    break_gamma(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(
        packages(&calls[0]),
        ["alpha", "beta", "gamma"],
        "the declared group builds first: {calls:?}"
    );
    for call in &calls[1..] {
        assert_eq!(packages(call).len(), 1, "then a target alone: {calls:?}");
    }
    for name in ["alpha", "beta"] {
        let row = target(&doc, name);
        assert_eq!(row["status"], "passed", "{doc}");
        assert_eq!(row["cases"]["passed"], 1, "{doc}");
    }
}

#[test]
fn a_target_whose_tests_did_not_build_fails_alone() {
    let sample = workspace("");
    break_gamma(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_ne!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[1..].iter().all(|call| packages(call) != ["gamma"]),
        "gamma's own error needs no second build: {calls:?}"
    );
    // A build failure stops the run's other targets even without fail-fast, so a sibling that had
    // not finished is stopped; none fails for gamma's error.
    for name in ["alpha", "beta"] {
        let status = &target(&doc, name)["status"];
        assert!(status == "passed" || status == "not_run", "{doc}");
    }
    assert_eq!(target(&doc, "gamma")["status"], "failed", "{doc}");
    assert!(
        doc.to_string()
            .contains("target `gamma`: Cargo failed to build the tests (`gamma` did not compile)"),
        "{doc}"
    );
}

#[test]
fn build_once_off_gives_each_target_its_own_cargo_call() {
    let sample = workspace("[rust]\nbuild-once = false\n");
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let mut calls = calls(tools.path());
    calls.sort();
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (call, name) in calls.iter().zip(["alpha", "beta", "gamma"]) {
        assert_eq!(packages(call), [name], "{calls:?}");
        assert_eq!(target(&doc, name)["rust_build"], "alone", "{doc}");
    }
}

#[test]
fn one_target_builds_alone_or_with_its_group_as_the_mode_says() {
    for (rust, mode) in [("", "alone"), ("[rust]\none-target = 'group'\n", "group")] {
        let sample = workspace(rust);
        let tools = tempfile::tempdir().expect("tools");
        let path = recording(tools.path());
        let (doc, exit) = run(&sample, &["alpha"], &path);
        let calls = calls(tools.path());
        assert_eq!(calls.len(), 1, "{mode}: {calls:?}");
        assert_eq!(target(&doc, "alpha")["rust_build"], mode, "{doc}");
        if mode == "alone" {
            assert_eq!(exit, 0, "its own features leave `extra` off: {doc}");
            assert_eq!(packages(&calls[0]), ["alpha"], "{calls:?}");
        } else {
            assert_eq!(exit, 1, "the group's features turn `extra` on: {doc}");
            assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
            expect_extra(&sample);
            let (doc, exit) = run(&sample, &["alpha"], &path);
            assert_eq!(exit, 0, "{doc}");
        }
    }
}

/// Two runs inside one queue lease, with an edit between them.
const NESTED: &str = r#"
"$1" run alpha beta --json --no-fail-fast > first.json || true
printf '#[test]\nfn alpha() { panic!("edited after the first run"); }\n' > alpha/src/lib.rs
"$1" run alpha beta --json --no-fail-fast > second.json || true
"#;

#[test]
fn a_second_run_in_the_same_lease_builds_again_and_sees_the_edit() {
    let sample = workspace("");
    expect_extra(&sample);
    let root = sample.dir.path();
    let (mut cmd, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let out = cmd
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args([
            "queue", "exec", "--memory", "2GiB", "--", "sh", "-ec", NESTED,
        ])
        .args(["nested", env!("CARGO_BIN_EXE_fastgate")])
        .output()
        .expect("queue exec");
    let report = |name: &str| -> Value {
        let text = fs::read_to_string(root.join(name)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_else(|err| panic!("{name}: {err}: {text}\n{out:?}"))
    };
    let first = report("first.json");
    assert_eq!(target(&first, "alpha")["status"], "passed", "{first}");
    assert_eq!(target(&first, "alpha")["rust_build"], "group", "{first}");
    let second = report("second.json");
    assert_eq!(target(&second, "alpha")["status"], "failed", "{second}");
    assert_eq!(target(&second, "alpha")["rust_build"], "group", "{second}");
    assert_eq!(target(&second, "beta")["status"], "passed", "{second}");
}

/// Holds `alpha`'s build back until `gamma`'s error has stopped the group's build.
const SLOW_BUILD: &str = "fn main() { std::thread::sleep(std::time::Duration::from_secs(5)); }\n";

#[test]
fn a_target_its_groups_failed_build_never_reached_reports_its_own_features() {
    let sample = workspace("");
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/build.rs"), SLOW_BUILD).expect("build script");
    fs::write(
        root.join("alpha/src/lib.rs"),
        "#[test]\nfn alpha() { assert!(!dep::extra(), \"built with the group's features\"); }\n",
    )
    .expect("alpha");
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[1..].iter().any(|call| packages(call) == ["alpha"]),
        "alpha built alone: {calls:?}"
    );
    let alpha = target(&doc, "alpha");
    assert_eq!(alpha["status"], "passed", "{doc}");
    assert_eq!(alpha["rust_build"], "alone", "{doc}");
    let beta = target(&doc, "beta");
    assert_eq!(beta["status"], "passed", "{doc}");
    let built_alone = calls[1..].iter().any(|call| packages(call) == ["beta"]);
    let expected = if built_alone { "alone" } else { "group" };
    assert_eq!(beta["rust_build"], expected, "{calls:?}\n{doc}");
}
