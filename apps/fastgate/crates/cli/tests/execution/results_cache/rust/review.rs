use super::{prepare, run};
use crate::common::{
    Sample, code,
    warm::{assert_hit, settle_inputs},
};
use std::{fs, path::Path};

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn external_nextest_builds_with_the_ordinary_rust_environment() {
    let fixture = Sample::new();
    prepare(&fixture, "nextest");
    fs::write(
        fixture.dir.path().join("src/lib.rs"),
        "#![feature(test)]\n#[test] fn check() {}",
    )
    .unwrap();

    for flag in ["--no-cache", "--cache"] {
        let (doc, out) = run(&fixture, flag, &[("RUSTC_BOOTSTRAP", "1")]);
        assert_eq!(code(&out), 1, "{flag}: {doc}");
        assert_ne!(doc["cache"][0]["decision"], "hit", "{doc}");
    }
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn ignored_inputs_named_by_a_glob_invalidate_the_rust_result() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    prepare(&fixture, "fastgate");
    append(
        root.join("fastgate.toml"),
        "reads = [\"generated/*.txt\"]\ninclude-ignored = [\"generated/*.txt\"]\n",
    );
    append(root.join(".gitignore"), "/generated/\n");
    fs::create_dir(root.join("generated")).unwrap();
    let input = root.join("generated/expected.txt");
    fs::write(&input, "green").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
#[test]
fn check() {
    assert_eq!(std::fs::read_to_string("generated/expected.txt").unwrap(), "green");
}
"#,
    )
    .unwrap();

    assert_hit_after_prime(&fixture, &[]);
    fs::write(input, "amber").unwrap();
    assert_failure(&fixture, &[]);
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn a_cargo_home_setting_is_an_effective_rust_input() {
    let fixture = Sample::new();
    prepare(&fixture, "nextest");
    let root = fixture.dir.path();
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join("config.toml");
    let env = [("CARGO_HOME", home.path().to_str().unwrap())];
    fs::write(
        root.join("src/lib.rs"),
        r#"
#[test]
fn check() {
    assert_eq!(std::env::var("CACHE_TEST_SETTING").as_deref(), Ok("green"));
}
"#,
    )
    .unwrap();
    fs::write(&settings, "[env]\nCACHE_TEST_SETTING = 'green'\n").unwrap();
    assert_hit_after_prime_with_inputs(&fixture, &env, &[home.path()]);

    fs::write(settings, "[env]\nCACHE_TEST_SETTING = 'amber'\n").unwrap();
    assert_failure(&fixture, &env);
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn a_different_cpu_grant_does_not_credit_a_wider_rust_pass() {
    let fixture = Sample::new();
    prepare(&fixture, "fastgate");
    fs::write(
        fixture.dir.path().join("src/lib.rs"),
        r#"
#[test]
fn check() {
    assert!(std::env::var("CARGO_BUILD_JOBS").unwrap().parse::<u32>().unwrap() > 1);
}
"#,
    )
    .unwrap();
    assert_hit_after_prime(&fixture, &[]);
    let config = fixture.home.path().join("fastgate/fastgate.toml");
    append(config, "cpu = '98%'\n");
    assert_failure(&fixture, &[]);
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn helper_binaries_exported_to_integration_tests_are_rechecked() {
    for runner in ["fastgate", "nextest", "cargo-test"] {
        let fixture = Sample::new();
        prepare(&fixture, runner);
        install_helper(&fixture);
        assert_hit_after_prime(&fixture, &[]);

        let helper = fixture.dir.path().join("target/debug/helper");
        fs::write(helper, "#!/bin/sh\nprintf broken\n").unwrap();
        let (doc, _) = run(&fixture, "--cache", &[]);
        assert_ne!(doc["cache"][0]["decision"], "hit", "{runner}: {doc}");
    }
}

fn install_helper(fixture: &Sample) {
    let root = fixture.dir.path();
    append(
        root.join("Cargo.toml"),
        "[[bin]]\nname = 'helper'\npath = 'src/helper.rs'\n",
    );
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config)
        .unwrap()
        .replace("lib = true", "tests = true");
    fs::write(config, text).unwrap();
    fs::write(
        root.join("src/helper.rs"),
        "fn main() { print!(\"green\"); }",
    )
    .unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/runs_helper.rs"),
        r#"
#[test]
fn check() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_helper")).output().unwrap();
    assert_eq!(output.stdout, b"green");
}
"#,
    )
    .unwrap();
}

pub(in crate::execution::results_cache) fn assert_hit_after_prime(
    fixture: &Sample,
    env: &[(&str, &str)],
) {
    assert_hit_after_prime_with_inputs(fixture, env, &[]);
}

fn assert_hit_after_prime_with_inputs(fixture: &Sample, env: &[(&str, &str)], inputs: &[&Path]) {
    settle_inputs(fixture, inputs);
    let check = || {
        let (doc, out) = run(fixture, "--cache", env);
        assert_eq!(
            code(&out),
            0,
            "{doc}\n{}",
            doc["targets"][0]["log"]
                .as_str()
                .and_then(|path| fs::read_to_string(path).ok())
                .unwrap_or_default()
        );
        doc
    };
    let prime = check();
    assert_eq!(prime["cache"][0]["decision"], "miss", "{prime}");
    assert_hit(check(), |doc| doc["cache"][0]["decision"] == "hit");
}

pub(in crate::execution::results_cache) fn assert_failure(fixture: &Sample, env: &[(&str, &str)]) {
    let (doc, out) = run(fixture, "--cache", env);
    assert_eq!(code(&out), 1, "{doc}");
    assert_ne!(doc["cache"][0]["decision"], "hit", "{doc}");
}

pub(in crate::execution::results_cache) fn append(path: std::path::PathBuf, text: &str) {
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn a_preflight_build_failure_is_not_retried_as_a_normal_build() {
    let fixture = Sample::new();
    prepare(&fixture, "nextest");
    let root = fixture.dir.path();
    append(root.join(".gitignore"), "/built-once\n");
    fs::write(
        root.join("build.rs"),
        r#"fn main() {
            if !std::path::Path::new("built-once").exists() {
                std::fs::write("built-once", b"set").unwrap();
                panic!("first build failed");
            }
        }"#,
    )
    .unwrap();
    let (doc, out) = run(&fixture, "--cache", &[]);
    assert_eq!(code(&out), 1, "{doc}");
    assert!(root.join("built-once").exists(), "{doc}");
    assert_ne!(doc["cache"][0]["decision"], "hit", "{doc}");
}
