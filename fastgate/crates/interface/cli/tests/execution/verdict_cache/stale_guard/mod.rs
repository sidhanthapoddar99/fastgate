//! Permanent proofs for the Rust stale-build guard: every stale-artifact attack must rebuild and
//! report the real test outcome (never reusing or storing a false pass), and good runs must stay
//! green without unnecessary rebuilds.

mod attacks;
mod build_scripts;
mod clippy;
mod compiler;
mod declared_inputs;
mod good_runs;
mod package_files;
mod trust;
mod warm_runs;
mod watched;

use super::rust::{Project, run_targets};
use crate::commands::schemas::{bundled, check, validator};
use crate::common::{self, Sample, fixture};
use serde_json::Value;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TARGETS: &str = "\
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
budget = '30s'
cache-inputs = 'declared'
";

const PASSING_LIB: &str = "pub fn value() -> i32 { 3 }\n";
const FAILING_LIB: &str = "pub fn value() -> i32 { 4 }\n";

fn workspace() -> Project {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(root, "mathlib", "", PASSING_LIB);
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    commit_workspace(root);
    Project::new(sample)
}

fn build_script_workspace(build_rs: &str, extra_files: &[(&str, &str)]) -> Project {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "",
        "include!(concat!(env!(\"OUT_DIR\"), \"/val.rs\"));\npub fn value() -> i32 { V }\n",
    );
    fs::write(root.join("mathlib/build.rs"), build_rs).unwrap();
    for (rel, body) in extra_files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    commit_workspace(root);
    Project::new(sample)
}

fn write_crate(root: &Path, name: &str, extra: &str, source: &str) {
    let folder = root.join(name);
    fs::create_dir_all(folder.join("src")).unwrap();
    fs::write(
        folder.join("Cargo.toml"),
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
    )
    .unwrap();
    fs::write(folder.join("src/lib.rs"), source).unwrap();
}

fn commit_workspace(root: &Path) {
    let lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo generate-lockfile");
    assert!(
        lock.status.success(),
        "cargo generate-lockfile failed: {}",
        String::from_utf8_lossy(&lock.stderr)
    );
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "stale-guard fixture"]);
}

fn run_at_dir(
    dir: &Path,
    home: &Path,
    extra: &[&str],
    targets: &[&str],
    env: &[(&str, &str)],
) -> (i32, Value) {
    let mut args = vec!["run", "--json"];
    args.extend_from_slice(extra);
    args.extend_from_slice(targets);
    let (mut command, _runtime) = fixture::command(dir, home);
    for (k, v) in env {
        command.env(k, v);
    }
    let out = command.args(&args).output().expect("fastgate run");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "run --json was not JSON ({e}): stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        )
    });
    (out.status.code().unwrap_or(-1), report)
}

fn target_entry<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["targets"]
        .as_array()
        .and_then(|arr| arr.iter().find(|t| t["name"] == name))
        .unwrap_or_else(|| panic!("target `{name}` missing from report: {report}"))
}

fn run_leaf(project: &Project) -> (i32, Value) {
    run_targets(project, &[], &["leaf"], &[])
}

/// Whether a stored pass answered for the target as it is now. A matching pass is sometimes drawn
/// for a check, and the target then runs again although its pass could be reused.
fn matched_pass(report: &Value) -> bool {
    let state = &target_entry(report, "leaf")["cache"]["state"];
    matches!(state.as_str(), Some("reused" | "sampled"))
}

/// Runs `leaf` until its pass is stored and matches, from sources no longer fresh on disk.
fn settle_pass(project: &Project) {
    std::thread::sleep(Duration::from_millis(2100));
    let (first, report) = run_leaf(project);
    assert_eq!(first, 0, "{report:#}");
    let (_, warm) = run_leaf(project);
    assert!(matched_pass(&warm), "first:\n{report:#}\nwarm:\n{warm:#}");
}

fn write_with_restored_mtime(path: &Path, new_contents: &str) {
    let mtime = fs::metadata(path).unwrap().modified().unwrap();
    fs::write(path, new_contents).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
}

fn assert_valid_run_json(report: &Value) {
    let schema = validator(&bundled("run.json"));
    check(&schema, report, "run.json");
}

fn log_compile_count(report: &Value, target_name: &str) -> usize {
    let log_path = target_entry(report, target_name)["log"]
        .as_str()
        .expect("target log path");
    fs::read_to_string(log_path)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.trim_start().starts_with("Compiling "))
        .count()
}

fn plain_cargo_test(dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) {
    let mut cmd = Command::new("cargo");
    cmd.arg("test").arg("--offline").args(args).current_dir(dir);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("cargo test");
    assert!(
        out.status.success(),
        "plain cargo test failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn restored_mtime_edit_is_caught_validated_and_never_stored_as_false_pass() {
    let project = workspace();
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    assert!(target_entry(&r1, "leaf").get("stale_build_guard").is_none());

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);

    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "restored-mtime edit must fail test: {r2}");
    assert_valid_run_json(&r2);
    let guard = &target_entry(&r2, "leaf")["stale_build_guard"];
    assert_eq!(guard["retried"], Value::Bool(true), "{r2}");
    assert!(guard["total_units"].as_u64().unwrap_or(0) >= 2, "{r2}");
    assert!(
        guard["files"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "mathlib/src/lib.rs")),
        "report should name the changed file: {r2}"
    );

    // Repeat run must also fail (no false pass stored) and needs no guard retry.
    let (rc3, r3) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc3, 1, "{r3}");
    assert!(target_entry(&r3, "leaf").get("stale_build_guard").is_none());
}

#[test]
fn clock_set_back_forgets_every_record_of_the_output_folder() {
    let project = workspace();
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Simulate a prior run recorded at a future timestamp (clock was later set back).
    let store = root.join("target/.fastgate-build-guard");
    let marks: Vec<PathBuf> = records(&store)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b"max-")
        })
        .collect();
    assert_eq!(marks.len(), 1, "one checkout keeps one mark: {marks:?}");
    let mark = fs::read_to_string(&marks[0]).unwrap();
    let header = mark.split('\t').next().unwrap();
    fs::write(&marks[0], format!("{header}\t4102444800\t0\n")).unwrap();

    // Trigger a normal compile of leaf so the recording finds a start before the newest one and forgets all.
    let mut leaf_src = fs::read_to_string(root.join("leaf/src/lib.rs")).unwrap();
    leaf_src.push_str("// touch\n");
    fs::write(root.join("leaf/src/lib.rs"), leaf_src).unwrap();
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");

    // Every record in the output folder was forgotten after the backwards clock check.
    let remaining = records(&store);
    assert!(
        remaining.is_empty(),
        "clock going backwards must forget all guard records, found: {remaining:?}"
    );

    // Next run treats every fresh unit as unrecorded and rebuilds them safely.
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(
        target_entry(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

/// Every record the guard keeps in its `store` folder.
fn records(store: &Path) -> Vec<PathBuf> {
    fs::read_dir(store)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "rec"))
        .collect()
}

/// Dates every file below `folder` one hour later.
fn date_one_hour_later(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            date_one_hour_later(&path);
        } else {
            let file = File::options().write(true).open(&path).unwrap();
            let built = file.metadata().unwrap().modified().unwrap();
            file.set_modified(built + Duration::from_secs(3600))
                .unwrap();
        }
    }
}

#[test]
fn edit_made_after_the_clock_was_set_back_is_never_hidden_by_the_older_build() {
    let project = workspace();
    let root = project.sample.dir.path();
    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // The build and its records are from an hour ahead, so Cargo finds every later edit older
    // than the build and calls the build fresh.
    let target = root.join("target");
    date_one_hour_later(&target);
    for record in records(&target.join(".fastgate-build-guard")) {
        let text = fs::read_to_string(&record).unwrap();
        fs::write(&record, one_hour_later(&text)).unwrap();
    }
    fs::write(root.join("mathlib/src/lib.rs"), FAILING_LIB).unwrap();

    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "the edit must reach the test: {r2}");
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // The corrected file passes again, and the guard settles on the new clock.
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { 2 + 1 }\n",
    )
    .unwrap();
    for _ in 0..2 {
        let (rc, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
        assert_eq!(rc, 0, "{report}");
    }
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(log_compile_count(&r3, "leaf"), 0, "{r3}");
    assert!(target_entry(&r3, "leaf").get("stale_build_guard").is_none());
}

/// The record `text` with the times of the build it describes one hour later.
fn one_hour_later(text: &str) -> String {
    let later = |line: &str| {
        let mut fields: Vec<String> = line.split('\t').map(str::to_owned).collect();
        let seconds = match fields[0].as_str() {
            "inv" | "fg-guard-v2" if fields.len() == 3 => 1,
            "dep" => 4,
            _ => return line.to_owned(),
        };
        fields[seconds] = (fields[seconds].parse::<i64>().unwrap() + 3600).to_string();
        fields.join("\t")
    };
    text.lines().map(|line| later(line) + "\n").collect()
}

#[test]
fn uplifted_binary_restored_mtime_and_cp_r_target_are_caught() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        "[target.app]\nrunner = 'rust'\npackages = ['app']\ntests = true\nbins = true\nbudget = '30s'\ncache-inputs = 'declared'\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['app']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::create_dir_all(root.join("app/tests")).unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.rs"),
        "fn main() { println!(\"3\"); }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/tests/cli.rs"),
        "#[test]\nfn bin_outputs_3() {\n    let out = std::process::Command::new(env!(\"CARGO_BIN_EXE_app\")).output().unwrap();\n    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), \"3\");\n}\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["app"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // 1. Restored-mtime edit on the uplifted binary's source.
    write_with_restored_mtime(
        &root.join("app/src/main.rs"),
        "fn main() { println!(\"4\"); }\n",
    );
    let (rc2, r2) = run_targets(&project, &[], &["app"], &[]);
    assert_eq!(
        rc2, 1,
        "uplifted binary restored-mtime edit must fail: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "app")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // 2. Restore a passing build, cp -r target (breaks hard links), edit main.rs, restore backup.
    fs::write(
        root.join("app/src/main.rs"),
        "fn main() { println!(\"3\"); }\n",
    )
    .unwrap();
    let (rc3, r3) = run_targets(&project, &[], &["app"], &[]);
    assert_eq!(rc3, 0, "{r3}");

    let backup = tempfile::tempdir().unwrap();
    let copy_status = Command::new("cp")
        .args(["-r", "target"])
        .arg(backup.path().join("target"))
        .current_dir(root)
        .status()
        .unwrap();
    assert!(copy_status.success());

    fs::write(
        root.join("app/src/main.rs"),
        "fn main() { println!(\"4\"); }\n",
    )
    .unwrap();
    fs::remove_dir_all(root.join("target")).unwrap();
    let restore_status = Command::new("cp")
        .args(["-r"])
        .arg(backup.path().join("target"))
        .arg(root.join("target"))
        .status()
        .unwrap();
    assert!(restore_status.success());

    let (rc4, r4) = run_targets(&project, &[], &["app"], &[]);
    assert_eq!(
        rc4, 1,
        "cp -r target with broken hard link on uplifted bin must fail: {r4}"
    );
}
