//! Real Cargo, libtest and rustdoc through the guarded runner.

use crate::common;
use crate::common::{Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const CONFIG: &str = "[defaults]\nrust-runner = 'cargo-test'\n[target.rust]\nrunner = 'rust'\n";
const BUILTIN: &str = "[target.rust]\nrunner = 'rust'\n";

fn project() -> Sample {
    let sample = Sample::new();
    let folder = sample.dir.path();
    for child in ["src", "tests"] {
        fs::create_dir(folder.join(child)).expect("source folder");
    }
    fs::write(folder.join("fastgate.toml"), CONFIG).expect("config");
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
    for key in ["RUSTC_BOOTSTRAP", "RUSTDOC", "NO_COLOR"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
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
fn native_cargo_uses_disk_when_the_ram_budget_is_unset_or_zero() {
    let sample = project();
    let home = sample.home.path().join("fastgate");
    for (settings, reason) in [
        ("", "RAM builds require an explicit positive budget"),
        (
            "[builds]\nram-budget = '0GiB'\n",
            "the configured machine RAM build budget is zero",
        ),
    ] {
        fs::write(
            home.join("fastgate.toml"),
            format!("{}{settings}", fixture::DISK_RESERVE),
        )
        .expect("disable RAM placement");
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        let target = &doc["targets"][0];
        assert_eq!(target["build_placement"], "disk", "{doc}");
        assert!(target["build_placement_reason"].is_string());
        if !common::guard_off() {
            assert_eq!(target["build_placement_reason"], reason);
        }
    }
    assert!(sample.dir.path().join("target/debug").is_dir());
}

#[test]
fn native_cargo_uses_an_explicit_ram_budget_and_reports_the_checkout() {
    let sample = project();
    let home = sample.home.path().join("fastgate");
    fs::write(
        home.join("fastgate.toml"),
        format!("{}[builds]\nram-budget = '8GiB'\n", fixture::DISK_RESERVE),
    )
    .expect("enable RAM placement");
    let (doctor, out) = sample.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doctor}");
    let budget = doctor["ram_builds"]["effective_bytes"]
        .as_u64()
        .expect("RAM budget");
    let runtime = sample.runtime();
    let space = rustix::fs::statvfs(&runtime).expect("fixture tmpfs space");
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    let swap = fs::read_to_string("/proc/swaps").expect("host swap status");
    if common::guard_off()
        || swap.lines().skip(1).any(|line| !line.trim().is_empty())
        || budget.min(free) < 4 << 30
    {
        return;
    }
    let (doc, exit) = run(
        &sample,
        &[],
        &[(
            "FASTGATE_PRIVATE_QUEUE",
            runtime.to_str().expect("runtime path"),
        )],
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["build_placement"], "ram", "{doc}");
    assert!(!sample.dir.path().join("target/debug").exists());

    let (doctor, out) = sample.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{doctor}");
    let ram = &doctor["ram_builds"];
    assert_eq!(ram["effective_bytes"], budget);
    let holding = &ram["checkouts"][0];
    assert_eq!(
        holding["checkout"],
        sample.dir.path().to_str().expect("checkout path")
    );
    assert!(
        holding["retained_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0),
        "{doctor}"
    );
    assert_eq!(holding["reserved_growth_bytes"], 0, "{doctor}");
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
    let config = sample.dir.path().join("fastgate.toml");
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
        sample.dir.path().join("fastgate.toml"),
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
                awk '/"fastgate_doctests"/ {exit} {print}' fixture-cargo-output
            else
                awk '!/"fastgate_doctests_end"/' fixture-cargo-output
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
        sample.dir.path().join("fastgate.toml"),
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

#[test]
fn builtin_runs_and_judges_doc_cases_including_compile_fail() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        LIB.replace(
            "/// assert_eq!(4, 2 + 2);",
            "/// assert_eq!(4, 2 + 2);\n/// println!(\"test result: example output\");\n/// assert!(std::env::var_os(\"FIXTURE_DOC_FAIL\").is_none());",
        ),
    )
    .unwrap();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        doc["cases"]["passed"], 5,
        "two doctests and three binary tests: {doc}"
    );
    let (doc, exit) = run(&sample, &["--filter", "doc"], &[]);
    assert_eq!(exit, 0, "doc-only name filter: {doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");

    let fail_doctest = [("FIXTURE_DOC_FAIL", "1")];
    let (doc, exit) = run(&sample, &[], &fail_doctest);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 4, "{doc}");
    let case = doc["failures"][0]["case"].as_str().expect("doc ID");
    assert!(case.starts_with("rustdoc/cargo-fixture "), "{doc}");
    let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
    assert!(log.contains("test result: example output"), "{log}");
    let (doc, exit) = run(&sample, &["--filter", "doc"], &fail_doctest);
    assert_eq!(exit, 1, "the name filter also keeps the failure: {doc}");
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
}

#[test]
fn builtin_exactly_reruns_a_native_case_in_a_binary_named_doctest() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    fs::write(
        root.join("tests/doctest.rs"),
        "#[test] fn native_failure() { panic!(\"native doctest binary\"); }\n",
    )
    .unwrap();
    let (doc, exit) = run(&sample, &["--no-fail-fast"], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "the doctests also ran: {doc}");
    let case = doc["failures"][0]["case"].as_str().unwrap();
    assert_eq!(case, "cargo-fixture::doctest native_failure");

    let (rerun, exit) = run(&sample, &["--case", case], &[]);
    assert_eq!(exit, 1, "{rerun}");
    assert_eq!(rerun["cases"]["selected"], 1, "{rerun}");
    assert_eq!(rerun["failures"][0]["case"], case, "{rerun}");
}

#[test]
fn builtin_accounts_for_ignored_cases_in_each_policy() {
    let sample = project();
    let root = sample.dir.path();
    for (policy, passed) in [("default", 5), ("only", 1), ("all", 6)] {
        fs::write(
            root.join("fastgate.toml"),
            format!("{BUILTIN}run-ignored = '{policy}'\n"),
        )
        .unwrap();
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 0, "{policy}: {doc}");
        assert_eq!(doc["cases"]["passed"], passed, "{policy}: {doc}");
        assert_eq!(
            doc["cases"]["skipped"],
            u32::from(policy == "default"),
            "{policy}: {doc}"
        );
    }
}

#[test]
fn builtin_skips_doctests_after_a_native_fail_fast_stop() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    let source = LIB.replace(
        "assert_eq!(4, 2 + 2);",
        "std::fs::write(\"doc-ran\", \"yes\").unwrap();",
    );
    fs::write(root.join("src/lib.rs"), source).unwrap();
    let (doc, exit) = run(&sample, &[], &[("FIXTURE_BIN_FAIL", "1")]);
    assert_eq!(exit, 1, "{doc}");
    assert!(!root.join("doc-ran").exists(), "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    let (doc, exit) = run(&sample, &["--no-fail-fast"], &[("FIXTURE_BIN_FAIL", "1")]);
    assert_eq!(exit, 1, "{doc}");
    assert!(root.join("doc-ran").exists(), "{doc}");
}

#[test]
fn builtin_distinguishes_empty_and_disabled_doctests() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    let manifest = root.join("Cargo.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("{original}\n[lib]\ndoctest = false\n")).unwrap();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "disabled docs: {doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
    assert!(!log.contains("Doc-tests cargo_fixture"), "{log}");

    fs::write(manifest, original).unwrap();
    fs::write(root.join("src/lib.rs"), "#[test] fn unit() {}\n").unwrap();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "empty rustdoc suite: {doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
    assert!(log.contains("Doc-tests cargo_fixture"), "{log}");
    assert!(log.contains("running 0 tests"), "{log}");
}

#[test]
fn builtin_requires_a_complete_suite_for_a_selected_library() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --doc ]; then
            echo 'error: no library targets found in package `cargo-fixture`' >&2
            exit 101
        fi
    done
fi
"#,
    );
    let (doc, exit) = run(&sample, &[], &[("PATH", &path)]);
    assert_eq!(exit, 3, "doctest run failed with a real library: {doc}");
    assert!(
        doc.to_string()
            .contains("Cargo did not finish reporting doctests"),
        "{doc}"
    );

    fs::remove_file(root.join("src/lib.rs")).unwrap();
    for selection in [
        "",
        "packages = ['cargo-fixture']\n",
        "packages = ['cargo-*']\n",
    ] {
        fs::write(root.join("fastgate.toml"), format!("{BUILTIN}{selection}")).unwrap();
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 0, "binary-only selection {selection:?}: {doc}");
        assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    }
}

#[test]
fn builtin_doctests_follow_cargos_package_selection() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let glob = format!("{BUILTIN}packages = ['[^ab]*']\n");
    fs::write(root.join("fastgate.toml"), &glob).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['amber', 'charcoal']\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'amber'\nversion = '0.1.0'\n\n[[package]]\nname = 'charcoal'\nversion = '0.1.0'\n",
    )
    .unwrap();
    for name in ["amber", "charcoal"] {
        let member = root.join(name);
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(
            member.join("Cargo.toml"),
            format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n"),
        )
        .unwrap();
    }
    let amber = root.join("amber/src");
    let charcoal = root.join("charcoal/src");
    fs::write(amber.join("lib.rs"), LIB).unwrap();
    fs::write(
        charcoal.join("main.rs"),
        "fn main() {}\n#[test] fn wrong_package() { panic!(\"wrong package\"); }\n",
    )
    .unwrap();

    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "Cargo selected the amber library: {doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");

    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --doc ]; then
            echo 'error: no library targets found in package `amber`' >&2
            exit 101
        fi
    done
fi
"#,
    );
    let (doc, exit) = run(&sample, &[], &[("PATH", &path)]);
    assert_eq!(exit, 3, "the selected library did not run doctests: {doc}");
    assert!(
        doc.to_string()
            .contains("Cargo did not finish reporting doctests"),
        "{doc}"
    );

    fs::remove_file(amber.join("lib.rs")).unwrap();
    fs::remove_file(charcoal.join("main.rs")).unwrap();
    fs::write(
        amber.join("main.rs"),
        "fn main() {}\n#[test] fn unit() {}\n",
    )
    .unwrap();
    fs::write(charcoal.join("lib.rs"), LIB).unwrap();
    for config in [format!("{BUILTIN}packages = ['amber']\n"), glob] {
        fs::write(root.join("fastgate.toml"), &config).unwrap();
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(
            exit, 0,
            "Cargo selected the amber binary with {config}: {doc}"
        );
        assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    }

    fs::remove_file(amber.join("main.rs")).unwrap();
    fs::write(amber.join("lib.rs"), LIB).unwrap();
    fs::write(root.join("fastgate.toml"), BUILTIN).unwrap();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "workspace-selected libraries: {doc}");
    assert_eq!(doc["cases"]["passed"], 6, "{doc}");
    let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
    for package in ["amber", "charcoal"] {
        assert_eq!(
            log.matches(&format!("Doc-tests {package}")).count(),
            1,
            "{log}"
        );
    }
}

#[test]
fn both_rust_runners_use_the_rustdoc_program_from_cargo_config() {
    let sample = project();
    let root = sample.dir.path();
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::create_dir(root.join("tools")).unwrap();
    fs::create_dir(root.join("runner")).unwrap();
    let rustdoc = root.join("tools/configured rustdoc");
    fs::write(
        &rustdoc,
        r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = --test ]; then
        printf '%s\n' called >> "$CARGO_MANIFEST_DIR/rustdoc-calls"
        [ "${FIXTURE_RUSTDOC_FAIL:-}" != 1 ] || exit 47
        break
    fi
done
exec rustdoc "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(rustdoc, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\nrustdoc = './tools/configured rustdoc'\n",
    )
    .unwrap();

    let calls = root.join("rustdoc-calls");
    for (runner, config) in [("built-in", BUILTIN), ("cargo-test", CONFIG)] {
        fs::write(
            root.join("fastgate.toml"),
            format!("{config}cwd = 'runner'\n"),
        )
        .unwrap();
        fs::write(&calls, "").unwrap();
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 0, "{runner}: {doc}");
        assert_eq!(doc["cases"]["passed"], 5, "{runner}: {doc}");
        assert!(
            !fs::read_to_string(&calls).unwrap().is_empty(),
            "{runner} bypassed rustdoc"
        );

        fs::write(&calls, "").unwrap();
        let (doc, exit) = run(&sample, &[], &[("FIXTURE_RUSTDOC_FAIL", "1")]);
        assert_eq!(exit, 3, "{runner}: {doc}");
        assert!(
            !fs::read_to_string(&calls).unwrap().is_empty(),
            "{runner} bypassed failing rustdoc"
        );
    }
}

#[test]
fn switching_rust_runner_reuses_every_cargo_build_unit_in_both_directions() {
    let sample = project();
    let root = sample.dir.path();
    let manifest = root.join("Cargo.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(
        manifest,
        format!(
            "{original}\n[features]\nfixture = []\n[profile.verification]\ninherits = 'test'\n"
        ),
    )
    .unwrap();
    let shared = "profile = 'verification'\nthreads = 2\nfeatures = ['fixture']\ntarget-dir = 'shared-build'\n";
    let runtime = sample.runtime();
    let runtime = runtime.to_str().expect("runtime path");
    // With Cargo's default tool selection, both runners give the build the same environment.
    // The compatibility wrapper consumes an explicit RUSTDOC override before starting Cargo.
    for (i, config) in [BUILTIN, CONFIG, BUILTIN].iter().enumerate() {
        fs::write(root.join("fastgate.toml"), format!("{config}{shared}")).unwrap();
        let (doc, exit) = run(
            &sample,
            &[],
            &[
                ("CARGO_TERM_VERBOSE", "true"),
                ("FASTGATE_PRIVATE_QUEUE", runtime),
            ],
        );
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 5, "{doc}");
        if i != 0 {
            let path = doc["targets"][0]["log"].as_str().expect("target log");
            let log = fs::read_to_string(path).unwrap();
            assert!(
                log.contains("Fresh cargo-fixture"),
                "missing freshness evidence: {log}"
            );
            assert!(
                !log.contains("Compiling ") && !log.contains("Dirty "),
                "rebuilt after switch: {log}"
            );
        }
    }
}
