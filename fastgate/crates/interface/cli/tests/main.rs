//! CLI integration tests share a single linked harness.
#[cfg(target_os = "linux")]
mod analysis;
#[cfg(target_os = "linux")]
mod commands;
#[cfg(target_os = "linux")]
mod common;
#[cfg(target_os = "linux")]
mod execution;
#[cfg(target_os = "linux")]
mod golden;
#[cfg(unix)]
mod limits;
#[cfg(target_os = "macos")]
mod mac_gate;
#[cfg(target_os = "linux")]
mod queue;
#[cfg(target_os = "linux")]
mod runners;
#[cfg(unix)]
mod sliceless;
mod uninstall;

/// The write cap's refusal off Linux keeps its words, so the plan that replaces it says the same.
#[cfg(not(target_os = "linux"))]
#[test]
fn a_write_cap_off_linux_is_refused_with_its_pinned_words() {
    let base = tempfile::tempdir().expect("test directory");
    let project = base.path().join("project");
    std::fs::create_dir(&project).expect("project folder");
    let api = "paths: ['**']\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
    fastgate_workspace::config::test_project::write(
        &project,
        &[
            ("fastgate.yaml", "id: fixture\n"),
            ("boundaries/api.yaml", api),
        ],
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .args(["run", "api.unit", "--write-cap", "1", "--json"])
        .current_dir(&project)
        .env("FASTGATE_HOME", base.path().join("home"))
        .output()
        .expect("fastgate starts");
    assert_eq!(output.status.code(), Some(3));
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostic");
    assert_eq!(
        doc["diagnostics"][0]["cause"],
        "the write cap is unsupported on this platform"
    );
}
