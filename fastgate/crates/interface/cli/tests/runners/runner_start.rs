//! The launcher separates a producer's startup from its workload result.

use crate::common;
use crate::common::busy::{piped, until_beside};
use crate::common::{Sample, code, stdout, write_script};
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Rule};

#[test]
fn an_invalid_utf8_guard_value_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sample::new();
    let out = s
        .command()
        .args(["run", "--only", "tests", "--json"])
        .env("FASTGATE_GUARD", std::ffi::OsStr::from_bytes(b"off\xff"))
        .output()
        .expect("run");
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    assert!(stdout(&out).contains("FG6032"));
}

/// Makes a command with these keys the one check of the project.
fn command(s: &Sample, keys: &str) {
    let own = format!("paths: ['**']\ncustom:\n  command: {{ type: test, {keys} }}\n");
    s.config(&[("boundaries/own.yaml", &own)]);
}

#[test]
fn an_unguarded_workload_gets_its_ready_setting() {
    let s = Sample::new();
    let run = "run: [sh, -c, 'test \"$ready\" = target']";
    command(&s, &format!("{run}, env: {{ ready: target }}"));
    let out = s.run_env(
        &["run", "--only", "tests", "--json"],
        &[("FASTGATE_GUARD", "off")],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn a_missing_executable_and_a_started_program_exiting_127_differ() {
    let s = Sample::new();
    for (run, expected, case) in [
        (r#"["/fastgate-test-does-not-exist"]"#, 3, "not_run"),
        (r#"["sh", "-c", "exit 125"]"#, 1, "failed"),
        (r#"["sh", "-c", "exit 127"]"#, 1, "failed"),
    ] {
        command(&s, &format!("run: {run}"));
        for guard in ["off", "required"] {
            if guard == "required" && common::guard_off() {
                continue;
            }
            let out = s.run_env(
                &["run", "--only", "tests", "--json"],
                &[("FASTGATE_GUARD", guard)],
            );
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
            assert_eq!(code(&out), expected, "{guard}: {doc}");
            assert_eq!(doc["targets"][0]["status"], case, "{guard}: {doc}");
            let install = doc.to_string().contains("mise install");
            assert_eq!(install, expected == 3, "{guard}: {doc}");
        }
    }
}

#[test]
fn a_whole_command_killed_by_a_signal_is_exit_3() {
    let s = Sample::new();
    command(&s, "run: [sh, -c, 'kill -KILL $$']");
    let (doc, out) = s.json(&["run", "--only", "tests"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert_eq!(doc["failures"][0]["status"], "failed", "{doc}");
}

#[test]
fn unguarded_checks_keep_unix_keys_that_are_not_shell_variables() {
    let s = Sample::new();
    let env = "env: { my.setting: value-sent }";
    command(&s, &format!("run: [/usr/bin/printenv, my.setting], {env}"));
    let out = s.run_env(
        &["run", "--only", "tests", "--json"],
        &[("FASTGATE_GUARD", "off")],
    );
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
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let root = s.dir.path();
    let shim = root.join("bash");
    write_script(
        &shim,
        r#"#!/bin/sh
if [ "$4" = fastgate-guard ]; then
  # As the guard does: start nothing before the group it may be stopped with holds it.
  read -r reply
  printf ready > "$5"
  echo preflight-only
  touch "${0%/*}/guard-preflight"
  sleep 60
  touch "${0%/*}/guard-went-on"
  exit 54
fi
exec /bin/bash "$@"
"#,
    );
    let path = format!(
        "{}:{}",
        root.display(),
        std::env::var("PATH").expect("PATH")
    );
    // The fixture's cap covers queue and scope setup as well as the held producer.
    command(&s, "run: [touch, workload-ran], limit: 10s");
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
    let mut child = piped(
        s.command()
            .args(["run", "--only", "tests", "--json"])
            .env("PATH", path)
            .envs([common::SHORT_RETIREMENT]),
    );
    let ready = s.dir.path().join("guard-preflight");
    until_beside(&mut child, "the guard entered preflight", || {
        ready.is_file()
    });
    let out = child.wait_with_output().expect("guard fixture finishes");
    assert!(
        !s.dir.path().join("guard-went-on").exists(),
        "the short fixture cap did not stop the stalled guard"
    );
    out
}

#[test]
fn a_scope_that_systemd_refuses_ends_the_run_at_once_with_the_reason() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let refusal = "fixture refusal";
    // The scope of a command, not the run's own, whose name has another first letter.
    let of_a_command = |call: &Call| {
        let unit = call.first.as_deref().unwrap_or_default();
        call.member == "StartTransientUnit" && unit.starts_with('w') && unit.ends_with(".scope")
    };
    let answer = Answer::error("org.freedesktop.DBus.Error.Failed", refusal);
    let bus = FakeSystemd::start(vec![Rule::when(of_a_command).answer(answer)]).expect("fake bus");
    command(&s, "run: ['true'], limit: 120s");
    let mut cmd = s.command();
    bus.point(&mut cmd)
        .args(["run", "--only", "tests", "--json"]);
    let out = cmd.env("FASTGATE_GUARD", "required").output().expect("run");
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(stdout(&out).contains(refusal), "{}", stdout(&out));
    let asked = bus.calls().into_iter().filter(of_a_command).count();
    assert_eq!(asked, 1, "a refusal is final, so systemd is asked once");
}

#[test]
fn a_brief_adopted_helper_gets_the_remaining_scope_retirement_grace() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let shim = s.dir.path().join("bash");
    write_script(
        &shim,
        r#"#!/bin/sh
for argument do
    if [ "$argument" = fastgate-guard ]; then
        # This helper starts before systemd moves the command into its own scope.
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
exec /bin/bash "$@"
"#,
    );
    let path = format!(
        "{}:{}",
        s.dir.path().display(),
        std::env::var("PATH").expect("PATH")
    );
    command(&s, "run: [touch, workload-done]");
    let out = s.run_env(
        &["run", "--only", "tests", "--json"],
        &[("PATH", &path), ("FASTGATE_GUARD", "required")],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(s.dir.path().join("scoped-helper-finished").is_file());
}
