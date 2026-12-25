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
#[cfg(target_os = "linux")]
mod queue;
#[cfg(target_os = "linux")]
mod runners;
#[cfg(unix)]
mod sliceless;
mod uninstall;

#[cfg(not(target_os = "linux"))]
#[test]
fn the_unsupported_db_broker_refuses_before_opening_the_home() {
    let base = tempfile::tempdir().expect("test directory");
    let home = base.path().join("unused-home");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .args(["db", "status", "--json"])
        // In a project with its config in `.fastgate/`, the command names that project's services.
        .current_dir(base.path())
        .env("FASTGATE_HOME", &home)
        .output()
        .expect("fastgate starts");
    assert_eq!(output.status.code(), Some(3));
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostic");
    assert_eq!(doc["diagnostics"][0]["code"], "FG7021");
    assert!(!home.exists());
}

/// The write cap's refusal off Linux keeps its words, so the plan that replaces it says the same.
#[cfg(not(target_os = "linux"))]
#[test]
fn a_write_cap_off_linux_is_refused_with_its_pinned_words() {
    let base = tempfile::tempdir().expect("test directory");
    let project = base.path().join("project");
    std::fs::create_dir(&project).expect("project folder");
    fastgate_workspace::config::migrate::write_test_project(
        project.join("fastgate.toml"),
        "[project]\nid = \"fixture\"\n[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("fixture config");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .args(["run", "t", "--write-cap", "1", "--json"])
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
