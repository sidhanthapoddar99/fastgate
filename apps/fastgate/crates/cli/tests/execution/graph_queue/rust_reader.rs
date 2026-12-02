//! A Rust leaf reads an owned prepare generation through the sealed reader.

use super::common::{self, Sample, fixture};
use std::{fs, path::Path, process::Command};

const SETTINGS: &str = r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
command = ["/bin/sh", "-ec", 'mkdir -p "$FASTGATE_RUN_DIR/studio"; printf sealed > "$FASTGATE_RUN_DIR/studio/witness"']

[target.reader]
runner = "rust"
selection = "opt-in"
lib = true
needs = ["prepare"]
reader-build-cache = ["target"]
"#;

#[test]
#[ignore = "requires guarded strace, unprivileged FUSE and local queue disk"]
fn bundled_nextest_falls_back_before_starting_a_sealed_rust_reader() {
    let sample = Sample::on_disk();
    let queue = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    checkout(sample.dir.path());
    let prepared = command(&sample, queue.path())
        .args(["audit", "bundle", "--prepare", "--json"])
        .output()
        .unwrap();
    common::assert_json_exit(&prepared, 0);
    let output = command(&sample, queue.path())
        .args(["run", "bundle", "--no-cache", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        common::code(&output),
        0,
        "{report}\n{}",
        super::reader_logs(&report)
    );
    assert_eq!(report["cases"]["passed"], 1, "{report}");
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("using external nextest"),
        "{report}"
    );
}

fn checkout(root: &Path) {
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir_all(root.join("target/cargo-home")).unwrap();
    fs::write(root.join("fastgate.toml"), SETTINGS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\n[package]\nname = 'sealed-reader'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fixture::lock(root, "sealed-reader");
    fs::write(
        root.join("src/lib.rs"),
        r#"#[test]
        fn reads_the_prepared_generation() {
            assert!(std::env::var_os("FASTGATE_OUTPUT_GENERATION").is_some());
            let stage = std::path::PathBuf::from(std::env::var_os("FASTGATE_RUN_DIR").unwrap());
            assert_eq!(std::fs::read_to_string(stage.join("studio/witness")).unwrap(), "sealed");
        }"#,
    )
    .unwrap();
}

fn command(sample: &Sample, queue: &Path) -> Command {
    let mut command = sample.command();
    let tools = std::env::var_os("RUSTUP_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap().join(".rustup"));
    command
        .env("FASTGATE_PRIVATE_QUEUE", queue)
        .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1)
        .env("RUSTUP_HOME", tools)
        .env("CARGO_HOME", sample.dir.path().join("target/cargo-home"));
    command
}
