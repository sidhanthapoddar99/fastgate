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
mod queue;
#[cfg(target_os = "linux")]
mod runners;

#[cfg(not(target_os = "linux"))]
#[test]
fn the_unsupported_db_broker_refuses_before_opening_the_home() {
    let base = tempfile::tempdir().expect("test directory");
    let home = base.path().join("unused-home");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .args(["db", "status", "--json"])
        .env("FASTGATE_HOME", &home)
        .output()
        .expect("fastgate starts");
    assert_eq!(output.status.code(), Some(3));
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON diagnostic");
    assert_eq!(doc["diagnostics"][0]["code"], "FG7021");
    assert!(!home.exists());
}
