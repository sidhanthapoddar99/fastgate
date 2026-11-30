//! Real Cargo, libtest and rustdoc through the guarded runner.

mod common;

use common::{Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;

const CONFIG: &str = "[target.rust]\nrunner = 'cargo-test'\n";

fn project() -> Sample {
    let sample = Sample::new();
    let folder = sample.dir.path();
    for child in ["src", "tests"] {
        fs::create_dir(folder.join(child)).expect("source folder");
    }
    fs::write(folder.join("fast-gate.toml"), CONFIG).expect("config");
    fs::write(
        folder.join("Cargo.toml"),
        "[package]\nname = 'cargo-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::write(
        folder.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'cargo-fixture'\nversion = '0.1.0'\n",
    )
    .expect("lockfile");
    fs::write(
        folder.join("build.rs"),
        r#"fn main() {
    println!("cargo:rerun-if-env-changed=RUSTC_BOOTSTRAP");
    assert!(std::env::var_os("RUSTC_BOOTSTRAP").is_none());
}
"#,
    )
    .expect("build script");
    fs::write(folder.join("src/lib.rs"), LIB).expect("library");
    fs::write(
        folder.join("src/main.rs"),
        r#"
fn main() {}
#[test]
fn duplicate() {
    assert!(std::env::var_os("FIXTURE_BIN_FAIL").is_none(), "wrong test binary ran");
}
"#,
    )
    .expect("binary");
    fs::write(
        folder.join("tests/integration.rs"),
        "#[test]\nfn outside() {}\n",
    )
    .expect("integration");
    sample
}

const LIB: &str = r#"
/// A documentation test.
///
/// ```
/// assert_eq!(4, 2 + 2);
/// ```
///
/// ```compile_fail
/// let invalid: u32 = "text";
/// ```
pub fn doc() {}

#[test]
fn duplicate() {}

#[test]
#[ignore]
fn ignored_case() {}
"#;

fn run(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    let command = ["run", "rust", "--json"]
        .into_iter()
        .chain(args.iter().copied())
        .collect::<Vec<_>>();
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &command,
        env,
    );
    let doc =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {}", stdout(&out)));
    (doc, code(&out))
}

#[test]
fn native_cargo_uses_the_default_disk_placement_and_explains_it() {
    let sample = project();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let target = &doc["targets"][0];
    assert_eq!(target["build_placement"], "disk", "{doc}");
    assert!(target["build_placement_reason"].is_string());
    assert!(sample.dir.path().join("target/debug").is_dir());
}

#[test]
fn cargo_runs_binary_and_documentation_tests_with_stable_ids_and_counts() {
    let sample = project();
    let (doc, exit) = run(&sample, &[], &[("RUSTC_BOOTSTRAP", "0")]);
    assert_eq!(exit, 0, "{doc}");
    let target = &doc["targets"][0]["cases"];
    assert_eq!(
        (target["passed"].as_u64(), target["skipped"].as_u64()),
        (Some(5), Some(1)),
        "{doc}"
    );
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &["times", "rust", "--slowest", "20", "--json"],
        &[],
    );
    let times: Value = serde_json::from_slice(&out.stdout).expect("history");
    let cases = times["cases"].as_array().expect("case rows");
    for id in [
        "cargo-fixture duplicate",
        "cargo-fixture::bin/cargo-fixture duplicate",
        "cargo-fixture::integration outside",
    ] {
        assert!(cases.iter().any(|c| c["case_id"] == id), "{times}");
    }
    assert_eq!(
        cases
            .iter()
            .filter(|r| r["case_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("cargo-fixture::doctest src/lib.rs - doc")))
            .count(),
        2,
        "{times}"
    );
}

#[test]
fn one_case_runs_in_only_its_binary_and_a_miss_names_nearby_cases() {
    let sample = project();
    let (doc, exit) = run(
        &sample,
        &["--case", "cargo-fixture duplicate"],
        &[("FIXTURE_BIN_FAIL", "1")],
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cases"]["passed"], 1, "{doc}");
    let (doc, exit) = run(&sample, &["--filter", "outsside"], &[]);
    assert_eq!(exit, 2, "{doc}");
    assert!(doc.to_string().contains("integration outside"), "{doc}");
}

#[test]
fn ignored_only_and_reported_failures_use_the_common_verdict() {
    let sample = project();
    let config = sample.dir.path().join("fast-gate.toml");
    fs::write(&config, format!("{CONFIG}run-ignored = 'only'\n")).expect("ignore policy");
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cases"]["passed"], 1);
    fs::write(config, CONFIG).expect("restore normal selection");
    let (doc, exit) = run(
        &sample,
        &["--filter", "duplicate"],
        &[("FIXTURE_BIN_FAIL", "1")],
    );
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(
        doc["failures"][0]["case"],
        "cargo-fixture::bin/cargo-fixture duplicate"
    );
}

#[test]
fn an_ignored_case_selected_by_policy_needs_an_outcome() {
    let sample = project();
    fs::write(
        sample.dir.path().join("fast-gate.toml"),
        format!("{CONFIG}run-ignored = 'all'\nlib = true\n"),
    )
    .unwrap();
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ]; then
    left=$#
    while [ "$left" -gt 0 ]; do
        word=$1
        shift
        [ "$word" = --include-ignored ] || set -- "$@" "$word"
        left=$((left - 1))
    done
fi
"#,
    );
    for selection in [&[][..], &["--case", "cargo-fixture ignored_case"][..]] {
        let (doc, exit) = run(&sample, selection, &[("PATH", &path)]);
        assert_eq!(exit, 3, "{doc}");
        assert_eq!(doc["cases"]["not_run"], 1, "{doc}");
        assert_eq!(doc["failures"][0]["case"], "cargo-fixture ignored_case");
    }
}

fn truncated_doctests(sample: &Sample, mode: &str) -> (Value, i32) {
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ]; then
    for word in "$@"; do
        if [ "$word" = --report-time ]; then
            "$real" "$@" > fixture-cargo-output
            code=$?
            if [ "$FIXTURE_TRUNCATE" = invocation ]; then
                awk '/"fast_gate_doctests"/ {exit} {print}' fixture-cargo-output
            else
                awk '!/"fast_gate_doctests_end"/' fixture-cargo-output
            fi
            exit "$code"
        fi
    done
fi
"#,
    );
    run(sample, &[], &[("PATH", &path), ("FIXTURE_TRUNCATE", mode)])
}

#[test]
fn passing_binaries_cannot_hide_missing_selected_doctests() {
    let sample = project();
    let (doc, exit) = truncated_doctests(&sample, "invocation");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 2, "{doc}");
}

#[test]
fn rustdoc_invocations_need_independent_inventory_and_an_explicit_close() {
    let sample = project();
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        "#[test]\nfn ordinary() {}\n",
    )
    .unwrap();
    for (mode, cause) in [
        (
            "invocation",
            "did not account for the same rustdoc invocations",
        ),
        (
            "closing-marker",
            "did not finish every selected test harness",
        ),
    ] {
        let (doc, exit) = truncated_doctests(&sample, mode);
        assert_eq!(exit, 3, "{doc}");
        assert!(doc.to_string().contains(cause), "{doc}");
        assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    }
}

#[test]
fn an_early_exit_with_status_zero_leaves_the_selected_cases_unrun() {
    let sample = project();
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        "#[test]\nfn a_short() { std::process::exit(0); }\n#[test]\nfn b_missing() {}\n",
    )
    .expect("tests");
    fs::write(
        sample.dir.path().join("fast-gate.toml"),
        format!("{CONFIG}threads = 1\nlib = true\n"),
    )
    .expect("config");
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    assert_eq!(doc["cases"]["not_run"], 2, "{doc}");
}

#[test]
fn a_compiler_build_failure_is_red() {
    let sample = project();
    fs::write(sample.dir.path().join("src/lib.rs"), "invalid Rust code").expect("bad source");
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(doc.to_string().contains("Cargo's build failed"), "{doc}");
}

fn local_dependency(sample: &Sample) -> String {
    let dir = sample.dir.path();
    fs::create_dir_all(dir.join("dep/src")).unwrap();
    fs::write(dir.join("dep/src/lib.rs"), "").unwrap();
    fs::write(
        dir.join("dep/Cargo.toml"),
        "[package]\nname = 'local-dep'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    let manifest = dir.join("Cargo.toml");
    let mut config = fs::read_to_string(&manifest).unwrap();
    config.push_str("\n[dependencies]\nlocal-dep = { path = 'dep' }\n");
    fs::write(manifest, config).unwrap();
    let file = dir.join("Cargo.lock");
    let mut lock = fs::read_to_string(&file).unwrap();
    lock.push_str(
        "dependencies = ['local-dep']\n\n[[package]]\nname = 'local-dep'\nversion = '0.1.0'\n",
    );
    fs::write(file, &lock).unwrap();
    common::git(dir, &["add", "Cargo.lock"]);
    common::git(dir, &["commit", "-qm", "fixture lockfile"]);
    lock
}

#[test]
fn listing_and_running_refuse_a_stale_tracked_lockfile() {
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ]; then
    for word in "$@"; do
        if [ "$word" = "$FIXTURE_STALE_AT" ]; then
            printf '%s\n' '[package]' "name = 'local-dep'" "version = '0.2.0'" "edition = '2024'" > dep/Cargo.toml
        fi
    done
fi
"#,
    );
    for stage in ["--list", "--report-time"] {
        let sample = project();
        let lock = local_dependency(&sample);
        let (doc, exit) = run(
            &sample,
            &[],
            &[("PATH", &path), ("FIXTURE_STALE_AT", stage)],
        );
        assert_eq!(exit, 3, "{stage}: {doc}");
        assert_eq!(
            fs::read_to_string(sample.dir.path().join("Cargo.lock")).unwrap(),
            lock
        );
        let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert!(log.contains("--locked"), "{stage}: {log}");
    }
}
