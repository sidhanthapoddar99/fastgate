//! The launcher separates a producer's startup from its workload result.

mod common;

use common::{Sample, code, stdout};

#[test]
fn an_invalid_utf8_guard_value_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["run", "--json"])
        .current_dir(s.dir.path())
        .env("FASTGATE_HOME", s.home.path().join("fastgate"))
        .env("FASTGATE_GUARD", std::ffi::OsStr::from_bytes(b"off\xff"))
        .output()
        .expect("run");
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    assert!(stdout(&out).contains("FG6032"));
}

#[test]
fn an_unguarded_workload_gets_its_ready_setting() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["sh", "-c", "test \"$ready\" = target"]
env = { ready = "target" }
"#;
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn a_missing_executable_and_a_started_program_exiting_127_differ() {
    let s = Sample::new();
    let path = s.dir.path().join("fast-gate.toml");
    for (command, expected, case) in [
        (r#"["/fast-gate-test-does-not-exist"]"#, 3, "not_run"),
        (r#"["sh", "-c", "exit 125"]"#, 1, "failed"),
        (r#"["sh", "-c", "exit 127"]"#, 1, "failed"),
    ] {
        std::fs::write(
            &path,
            format!("[target.t]\nrunner='command'\ncommand={command}\n"),
        )
        .expect("config");
        for guard in ["off", "required"] {
            if guard == "required" && common::guard_off() {
                continue;
            }
            let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", guard)]);
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
            assert_eq!(code(&out), expected, "{guard}: {doc}");
            assert_eq!(doc["targets"][0]["status"], case, "{guard}: {doc}");
        }
    }
}

#[test]
fn a_whole_command_killed_by_a_signal_is_exit_3() {
    let s = Sample::new();
    let command = "[target.t]\nrunner='command'\ncommand=['sh', '-c', 'kill -KILL $$']\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), command).expect("config");
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(doc["failures"][0]["status"], "failed", "{doc}");
}

#[test]
fn unguarded_targets_keep_unix_keys_that_are_not_shell_variables() {
    let s = Sample::new();
    let settings = r#"
[target.t]
runner = "command"
command = ["/usr/bin/printenv", "my.setting"]
env = { "my.setting" = "value-sent" }
"#;
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("value-sent")
    );
}

#[test]
fn a_cap_during_startup_is_not_a_timed_out_workload() {
    use std::os::unix::fs::PermissionsExt;
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let shim = s.dir.path().join("bash");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$4\" = fast-gate-guard ]; then\n  printf ready > \"$5\"\n  echo preflight-only\n  sleep 30\n  exit 54\nfi\nexec /bin/bash \"$@\"\n",
    )
    .expect("guard fixture");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        s.dir.path().display(),
        std::env::var("PATH").expect("PATH")
    );
    let settings = "[target.t]\nrunner='command'\ncommand=['true']\ntimeout='2s'\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("PATH", &path)]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("preflight-only")
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc.to_string()
            .contains("before workload exec could be confirmed")
    );
}
