use crate::common::{self, Sample};
use std::fs;
use std::path::PathBuf;

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn rust_cache_rechecks_the_test_program_and_its_declared_inputs() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    for runner in ["fastgate", "nextest", "cargo-test"] {
        prepare(&fixture, runner);
        let run = || run(&fixture, "--cache", &[]);
        let (prime, out) = run();
        assert_eq!(common::code(&out), 0, "{runner}: {prime}");
        assert_eq!(
            prime["cache"][0]["decision"],
            "miss",
            "{runner}: {prime}: {}",
            fs::read_to_string(prime["targets"][0]["log"].as_str().unwrap()).unwrap()
        );
        let (same, out) = run();
        assert_eq!(common::code(&out), 0, "{runner}: {same}");
        assert_eq!(same["cache"][0]["decision"], "hit", "{runner}: {same}");
        let bin = test_program(root.join("target")).expect("Cargo test executable");
        fs::remove_file(bin).unwrap();
        let (rebuilt, out) = run();
        assert_eq!(common::code(&out), 0, "{runner}: {rebuilt}");
        assert_eq!(
            rebuilt["cache"][0]["decision"], "miss",
            "{runner}: {rebuilt}"
        );
        fs::write(
            root.join("src/lib.rs"),
            "#[test] fn check() { panic!(\"planted\"); }",
        )
        .unwrap();
        let (changed, out) = run();
        assert_eq!(common::code(&out), 1, "{runner}: {changed}");
        assert_eq!(
            changed["targets"][0]["status"], "failed",
            "{runner}: {changed}"
        );
    }
}

pub(super) fn run(
    fixture: &Sample,
    flag: &str,
    extra: &[(&str, &str)],
) -> (serde_json::Value, std::process::Output) {
    run_named(fixture, "t", flag, extra)
}

fn run_named(
    fixture: &Sample,
    name: &str,
    flag: &str,
    extra: &[(&str, &str)],
) -> (serde_json::Value, std::process::Output) {
    let user_home = std::env::home_dir().unwrap();
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home.join(".rustup"));
    let cargo = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home.join(".cargo"));
    let mut environment = vec![
        ("FASTGATE_GUARD", "required"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("RUSTUP_HOME", rustup.to_str().unwrap()),
        ("CARGO_HOME", cargo.to_str().unwrap()),
        ("RUSTUP_TOOLCHAIN", "1.100.1"),
        common::LIGHT_JOBS,
    ];
    environment.extend_from_slice(extra);
    fixture.json_env(&["run", flag, name], &environment)
}

pub(super) fn prepare(fixture: &Sample, runner: &str) {
    let root = fixture.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"[defaults]
rust-runner = "{runner}"
[target.t]
runner = "rust"
cache-inputs = "declared"
lib = true
target-dir = "target"
env = {{ CARGO_BUILD_BUILD_DIR = "target" }}
owns = ["src/**", "Cargo.toml"]
"#
        ),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\n\n[package]\nname = 'gate-cache-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'gate-cache-fixture'\nversion = '0.1.0'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "#[test] fn check() {}").unwrap();
    fs::write(root.join(".gitignore"), "/target/\n").unwrap();
}

fn test_program(dir: PathBuf) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let meta = entry.metadata().ok()?;
        if meta.is_dir() {
            if let Some(found) = test_program(path) {
                return Some(found);
            }
        } else if meta.permissions().mode() & 0o111 != 0
            && entry
                .file_name()
                .to_str()?
                .starts_with("gate_cache_fixture-")
        {
            return Some(path);
        }
    }
    None
}

mod review;
pub(super) use review::{append, assert_failure, assert_hit_after_prime};
mod eviction;
mod linker;
