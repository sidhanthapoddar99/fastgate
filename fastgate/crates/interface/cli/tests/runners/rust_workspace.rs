//! Real Cargo, libtest and rustdoc through the guarded runner.

use crate::common;
use crate::common::{Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const CONFIG: &str = "[target.rust]\nrunner = 'rust'\n";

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
fn a_compiler_build_failure_is_red() {
    let sample = project();
    fs::write(sample.dir.path().join("src/lib.rs"), "invalid Rust code").expect("bad source");
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(
        doc.to_string().contains("Cargo failed to build the tests"),
        "{doc}"
    );
}

#[test]
fn a_broken_builds_kept_cause_is_the_compilers_error_without_its_secret() {
    let secret = "s3cr3t-value-123";
    let sample = project();
    let source =
        "pub const KEY: &[u8] = include_bytes!(concat!(\"/\", env!(\"API_TOKEN\"), \".pem\"));";
    fs::write(sample.dir.path().join("src/lib.rs"), source).expect("bad source");
    let (doc, exit) = run(&sample, &[], &[("API_TOKEN", secret)]);
    assert_eq!(exit, 1, "{doc}");
    assert!(!doc.to_string().contains(secret), "{doc}");
    let (status, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{status}");
    let cause = &status["status"]["commands"]["causes"][0];
    let text = cause["cause"].to_string();
    assert!(
        text.contains("error: couldn't read `/[redacted].pem`"),
        "{cause}"
    );
    let place = cause["location"].as_str().expect("a place");
    assert!(place.starts_with("src/lib.rs:1:"), "{cause}");
    assert!(!status.to_string().contains(secret), "{status}");
}

#[test]
fn a_failed_link_and_a_failed_build_script_are_kept_with_what_went_wrong() {
    let sample = project();
    let root = sample.dir.path();
    let kept = |failed: &str, words: &str| {
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 1, "{doc}");
        let (status, out) = sample.json(&["status", "--machine"]);
        assert_eq!(code(&out), 0, "{status}");
        let cause = status["status"]["commands"]["causes"][0]["cause"].to_string();
        assert!(cause.contains(failed) && cause.contains(words), "{cause}");
    };
    let missing = "unsafe extern \"C\" { fn nope_a(); }\n\
                   #[test]\nfn t() { unsafe { nope_a() } }\n";
    fs::write(root.join("src/lib.rs"), missing).expect("source");
    kept("error: linking failed: ", "nope_a");
    fs::write(root.join("src/lib.rs"), "").expect("source");
    let script = "fn main() { panic!(\"no libfoo\"); }";
    fs::write(root.join("build.rs"), script).expect("script");
    kept("failed to run custom build command for `", ": no libfoo");
}

#[test]
fn builtin_runs_and_judges_doc_cases_including_compile_fail() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
fn a_should_panic_case_that_fails_is_a_failure_of_that_case() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    fs::write(
        root.join("tests/panics.rs"),
        "#[test] #[should_panic] fn quiet() {}\n\
         #[test] #[should_panic(expected = \"left\")] fn other() { panic!(\"right\") }\n\
         #[test] #[should_panic] fn loud() { panic!() }\n",
    )
    .unwrap();
    let (doc, exit) = run(&sample, &["--no-fail-fast"], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 6, "{doc}");
    assert_eq!(doc["cases"]["failed"], 2, "{doc}");
    for failure in doc["failures"].as_array().unwrap() {
        let case = failure["case"].as_str().unwrap();
        assert!(case.starts_with("cargo-fixture::panics "), "{doc}");
    }
}

#[test]
fn builtin_accounts_for_ignored_cases_in_each_policy() {
    let sample = project();
    let root = sample.dir.path();
    for (policy, passed) in [("default", 5), ("only", 1), ("all", 6)] {
        fs::write(
            root.join("fastgate.toml"),
            format!("{CONFIG}run-ignored = '{policy}'\n"),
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
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
        fs::write(root.join("fastgate.toml"), format!("{CONFIG}{selection}")).unwrap();
        let (doc, exit) = run(&sample, &[], &[]);
        assert_eq!(exit, 0, "binary-only selection {selection:?}: {doc}");
        assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    }
}

#[test]
fn builtin_doctests_follow_cargos_package_selection() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let glob = format!("{CONFIG}packages = ['[^ab]*']\n");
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

    fs::remove_file(amber.join("lib.rs")).unwrap();
    fs::remove_file(charcoal.join("main.rs")).unwrap();
    fs::write(
        amber.join("main.rs"),
        "fn main() {}\n#[test] fn unit() {}\n",
    )
    .unwrap();
    fs::write(charcoal.join("lib.rs"), LIB).unwrap();
    for config in [format!("{CONFIG}packages = ['amber']\n"), glob] {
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
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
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
fn the_rust_runner_uses_the_rustdoc_program_from_cargo_config() {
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
    fs::write(
        root.join("fastgate.toml"),
        format!("{CONFIG}cwd = 'runner'\n"),
    )
    .unwrap();
    fs::write(&calls, "").unwrap();
    let (doc, exit) = run(&sample, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "{doc}");
    assert!(
        !fs::read_to_string(&calls).unwrap().is_empty(),
        "bypassed rustdoc"
    );

    fs::write(&calls, "").unwrap();
    let (doc, exit) = run(&sample, &[], &[("FIXTURE_RUSTDOC_FAIL", "1")]);
    assert_eq!(exit, 3, "{doc}");
    assert!(
        !fs::read_to_string(&calls).unwrap().is_empty(),
        "bypassed failing rustdoc"
    );
}
