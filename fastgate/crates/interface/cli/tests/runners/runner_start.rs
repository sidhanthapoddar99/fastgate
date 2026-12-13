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
    std::fs::write(s.dir.path().join("fastgate.toml"), settings).expect("config");
    let out = s.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn a_missing_executable_and_a_started_program_exiting_127_differ() {
    let s = Sample::new();
    let path = s.dir.path().join("fastgate.toml");
    for (command, expected, case) in [
        (r#"["/fastgate-test-does-not-exist"]"#, 3, "not_run"),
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
    std::fs::write(s.dir.path().join("fastgate.toml"), command).expect("config");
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
    std::fs::write(s.dir.path().join("fastgate.toml"), settings).expect("config");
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
    let root = s.dir.path();
    let shim = root.join("bash");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
if [ "$4" = fastgate-guard ]; then
  printf ready > "$5"
  echo preflight-only
  touch "${0%/*}/guard-preflight"
  sleep 30
  exit 54
fi
exec /bin/bash "$@"
"#,
    )
    .expect("guard fixture");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        root.display(),
        std::env::var("PATH").expect("PATH")
    );
    // The fixture's cap covers queue and scope setup as well as the held producer.
    let settings =
        "[target.t]\nrunner='command'\ncommand=['touch', 'workload-ran']\ntimeout='4s'\n";
    std::fs::write(root.join("fastgate.toml"), settings).expect("config");
    let out = run_to_preflight(&s, &path);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        root.join("guard-preflight").is_file(),
        "guard never entered preflight: {doc}"
    );
    assert!(!root.join("workload-ran").exists());
    let log = doc["targets"][0]["log"]
        .as_str()
        .unwrap_or_else(|| panic!("the entered guard has no log: {doc}"));
    assert!(
        std::fs::read_to_string(log)
            .expect("log")
            .contains("preflight-only"),
        "the startup fixture did not enter the guard: {doc}"
    );
    assert!(
        doc.to_string()
            .contains("before workload exec could be confirmed"),
        "{doc}"
    );
}

fn run_to_preflight(s: &Sample, path: &str) -> std::process::Output {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let mut child = s
        .command()
        .args(["run", "--json"])
        .env("PATH", path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the guard fixture");
    let ready = s.dir.path().join("guard-preflight");
    let end = Instant::now() + Duration::from_secs(20);
    while !ready.is_file() && child.try_wait().expect("status").is_none() {
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the fixture never reached guard preflight");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let entered = Instant::now();
    let out = child.wait_with_output().expect("guard fixture finishes");
    assert!(
        entered.elapsed() < Duration::from_secs(9),
        "the short fixture cap did not stop the stalled guard"
    );
    out
}

#[test]
fn a_scope_that_systemd_refuses_ends_the_run_at_once_with_the_reason() {
    use std::os::unix::fs::PermissionsExt;
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let shim = s.dir.path().join("systemd-run");
    let refusal = "Failed to start transient scope unit: fixture refusal";
    let script = format!(
        "#!/bin/sh\nfor argument do\n    [ \"$argument\" != fastgate-guard ] || {{ echo '{refusal}' >&2; exit 1; }}\ndone\nexec /usr/bin/systemd-run \"$@\"\n"
    );
    std::fs::write(&shim, script).expect("refusing launcher");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        s.dir.path().display(),
        std::env::var("PATH").expect("PATH")
    );
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        "[target.t]\nrunner='command'\ntimeout='120s'\ncommand=['true']\n",
    )
    .expect("config");
    let began = std::time::Instant::now();
    let out = s.run_env(
        &["run", "--json"],
        &[("PATH", &path), ("FASTGATE_GUARD", "required")],
    );
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(stdout(&out).contains(refusal), "{}", stdout(&out));
    assert!(began.elapsed() < std::time::Duration::from_secs(25));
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
    if [ "$argument" = fastgate-guard ]; then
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
        s.dir.path().join("fastgate.toml"),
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
