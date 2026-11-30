//! The launcher separates a producer's startup from its workload result.

use crate::common;
use crate::common::{Sample, code, stdout};

#[test]
fn an_invalid_utf8_guard_value_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = s
        .command()
        .args(["run", "--json"])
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
    // Enter the guard even under a busy user manager before exercising the startup deadline.
    let settings = "[target.t]\nrunner='command'\ncommand=['true']\ntimeout='8s'\n";
    std::fs::write(s.dir.path().join("fast-gate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("PATH", &path)]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["targets"][0]["log"].as_str().expect("log");
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("preflight-only"),
        "the startup fixture did not enter the guard: {doc}"
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc.to_string()
            .contains("before workload exec could be confirmed")
    );
}

#[test]
fn a_brief_adopted_helper_gets_the_remaining_scope_retirement_grace() {
    use std::os::unix::fs::PermissionsExt;
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let shim = s.dir.path().join("systemd-run");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
for argument do
    if [ "$argument" = fast-gate-guard ]; then
        # This helper starts before systemd moves the target into its own scope.
        (
            for retry in 1 2 3 4 5 6 7 8 9 10; do
                test ! -f workload-done || break
                sleep 0.05
            done
            sleep 1
            test ! -f workload-done || touch scoped-helper-finished
        ) </dev/null >/dev/null 2>&1 &
        break
    fi
done
exec /usr/bin/systemd-run "$@"
"#,
    )
    .expect("scoped launcher fixture");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        s.dir.path().display(),
        std::env::var("PATH").expect("PATH")
    );
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner='command'\ncommand=['touch','workload-done']\n",
    )
    .expect("config");
    let out = s.run_env(
        &["run", "--json"],
        &[("PATH", &path), ("FASTGATE_GUARD", "required")],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(s.dir.path().join("scoped-helper-finished").is_file());
}
