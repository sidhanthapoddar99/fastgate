//! Exercise the real descendant recorder and the selection check across separate invocations.

use crate::common;
use crate::common::{LIGHT_JOBS, Sample};
use serde_json::Value;
use std::path::Path;

fn fixture_audit_log(sample: &Sample, doc: &Value) -> String {
    let Some(path) = doc["log"].as_str().map(Path::new) else {
        return "the audit did not report a log".into();
    };
    if !path.starts_with(sample.home.path()) {
        return "the audit log path is outside the fixture home".into();
    }
    std::fs::read_to_string(path).unwrap_or_else(|why| format!("could not read audit log: {why}"))
}

#[test]
fn ordinary_input_audit_removes_inherited_session_state() {
    let sample = Sample::new();
    let config = format!(
        r#"{}
[cache]
strip-session-env = ["PROJECT_SESSION"]
[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test -z "${{HC_TERMINAL_ID+x}}${{PROJECT_SESSION+x}}"']
"#,
        common::audit_system_roots()
    );
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, out) = sample.json_env(
        &["audit", "t"],
        &[
            LIGHT_JOBS,
            ("HC_TERMINAL_ID", "fixture-terminal"),
            ("PROJECT_SESSION", "fixture-project"),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{doc}");
}

#[test]
fn check_rejects_auditing_removed_names_unless_the_target_sets_them() {
    let sample = Sample::new();
    let config = r#"[cache]
strip-session-env = ["PROJECT_SESSION"]
[target.t]
runner = "command"
command = ["/bin/true"]
[target.t.audit]
environment = ["HC_TERMINAL_ID", "PROJECT_SESSION"]
"#;
    let file = sample.dir.path().join("fastgate.toml");
    std::fs::write(&file, config).unwrap();
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(2), "{doc}");
    let causes: Vec<_> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|note| note["cause"].as_str())
        .collect();
    assert!(
        causes.iter().any(|cause| cause.contains("HC_TERMINAL_ID")),
        "{doc}"
    );
    assert!(
        causes.iter().any(|cause| cause.contains("PROJECT_SESSION")),
        "{doc}"
    );

    let explicit = config.replace(
        "[target.t.audit]",
        "env = { HC_TERMINAL_ID = 'explicit', PROJECT_SESSION = 'explicit' }\n[target.t.audit]",
    );
    std::fs::write(file, explicit).unwrap();
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
}

#[test]
fn a_childs_hidden_input_survives_failure_and_fails_strict_check() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join("planted"), "fixture input\n").unwrap();
    common::git(root, &["add", "planted"]);
    std::fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "/bin/sh -c 'read fixture < planted'; exit 12"]
owns = ["fastgate.toml"]
[target.t.audit]
strict = true
environment = ["PATH", "MISSING_FIXTURE_SETTING"]
"#,
            common::audit_system_roots()
        ),
    )
    .unwrap();
    common::git(root, &["add", "fastgate.toml"]);
    common::git(root, &["commit", "-qm", "audited fixture"]);

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert!(!out.status.success(), "{audit:#}");
    assert_eq!(audit["audit"]["passed"], false, "{audit:#}");
    let record = &audit["audit"]["runs"][0];
    let inputs = record["inputs"]
        .as_array()
        .expect("the failed run retained its observations");
    assert!(
        inputs
            .iter()
            .any(|input| input["kind"] == "content" && input["path"] == "planted"),
        "{audit:#}"
    );
    assert!(
        record["environment"]
            .as_array()
            .unwrap()
            .contains(&Value::from("MISSING_FIXTURE_SETTING"))
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture input"));

    let (check, out) = sample.json(&["check"]);
    assert!(!out.status.success(), "{check:#}");
    assert!(
        check["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == "FG6014" && d["cause"].as_str().unwrap_or_default().contains("planted")
        }),
        "{check:#}"
    );
}

#[test]
fn ignored_content_cannot_pass_a_wide_rule() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join(".gitignore"), "planted\n").unwrap();
    std::fs::write(root.join("planted"), "ignored bytes\n").unwrap();
    let config = format!(
        r#"{}
[[rule]]
paths = ["*"]
owner = "fixture"
[group.fixture]
selects = ["t"]
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "read fixture < planted"]
[target.t.audit]
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(0), "{audit:#}");
    assert_eq!(audit["audit"]["passed"], false);
    let findings = audit["diagnostics"].as_array().unwrap();
    assert!(
        findings.iter().any(|f| {
            f["code"] == "FG6014"
                && f["severity"] == "warning"
                && f["notes"].as_array().unwrap().iter().any(|note| {
                    note.as_str()
                        .is_some_and(|note| note.contains("track the input"))
                })
        }),
        "{audit:#}"
    );
}

#[test]
fn an_audit_closes_a_callers_lock_descriptor_before_running_the_target() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "if (: >&9) 2>/dev/null; then exit 1; fi"]
[target.t.audit]
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    let mut audit = sample.command();
    audit.env(LIGHT_JOBS.0, LIGHT_JOBS.1);
    let out = std::process::Command::new("/bin/bash")
        .env_clear()
        .envs(audit.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
        .current_dir(root)
        .args(["-p", "-c", r#"exec 9>>"$1"; shift; exec "$@""#, "fixture"])
        .arg(root.join("caller.lock"))
        .arg(audit.get_program())
        .args(["audit", "t", "--json"])
        .output()
        .expect("run audit with the caller's lock FD open");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("audit JSON");
    assert_eq!(out.status.code(), Some(0), "{doc:#}");
}

#[test]
fn a_pathname_only_exec_in_a_mutable_view_keeps_the_audit_incomplete() {
    let sample = Sample::new();
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "exit 5"]
[target.t.audit]
strict = true
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert!(!out.status.success(), "{audit:#}");
    assert_eq!(audit["audit"]["passed"], false);
    assert!(
        audit["audit"]["runs"][0]["unkeyable"]
            .as_array()
            .unwrap()
            .contains(&Value::from("unbound-path")),
        "{audit:#}"
    );
    let (check, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(3), "{check:#}");
}

#[test]
fn a_retargeted_symlink_does_not_supply_the_object_a_metadata_probe_saw() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join("before"), "").unwrap();
    std::fs::write(root.join("after"), "").unwrap();
    std::os::unix::fs::symlink("before", root.join("alias")).unwrap();
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "test -f alias && /usr/bin/ln -sfn after alias"]
[target.t.audit]
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();

    let (audit, _) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(
        std::fs::read_link(root.join("alias")).unwrap(),
        std::path::Path::new("after")
    );
    let record = &audit["audit"]["runs"][0];
    let inputs = record["inputs"].as_array().expect("advisory inputs");
    assert!(
        inputs
            .iter()
            .any(|entry| entry["path"] == "alias" && entry["kind"] == "metadata")
    );
    assert!(!inputs.iter().any(|entry| entry["path"] == "after"));
    assert!(
        record["unkeyable"]
            .as_array()
            .unwrap()
            .contains(&Value::from("unbound-path"))
    );
}

#[test]
fn an_ignored_file_that_was_present_cannot_be_credited_as_missing() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join(".gitignore"), "planted\n").unwrap();
    std::fs::write(root.join("planted"), "").unwrap();
    let config = format!(
        r#"{}
[[rule]]
paths = ["*"]
owner = "fixture"
[group.fixture]
selects = ["t"]
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "test -f planted && /usr/bin/rm planted"]
[target.t.audit]
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();

    let (audit, _) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert!(!root.join("planted").exists());
    let record = &audit["audit"]["runs"][0];
    assert!(
        record["inputs"].as_array().unwrap().iter().any(|input| {
            input["path"] == "planted"
                && input["kind"] == "metadata"
                && input["presence"] == "present"
        }),
        "{audit:#}"
    );
    assert!(
        audit["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "FG6014"
                    && diagnostic["cause"]
                        .as_str()
                        .is_some_and(|cause| cause.contains("`planted`"))
            }),
        "{audit:#}"
    );
}

#[test]
fn a_saved_audit_requires_the_same_source_and_effective_execution() {
    let sample = Sample::new();
    let root = sample.dir.path();
    for (file, command) in [("fastgate.toml", "true"), ("other.toml", "false")] {
        let config = format!(
            r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "{command}"]
[target.t.audit]
strict = true
environment = []
"#,
            common::audit_system_roots()
        );
        std::fs::write(root.join(file), config).unwrap();
    }
    common::git(root, &["add", "fastgate.toml", "other.toml"]);
    common::git(root, &["commit", "-qm", "audited inputs"]);
    let (audit, _) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(audit["audit"]["clean_source"], true, "{audit:#}");

    let reason = |args: &[&str], expected: &str| {
        let (check, out) = sample.json(args);
        assert_eq!(out.status.code(), Some(3), "{check:#}");
        assert!(
            check["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| {
                    diagnostic["code"] == "FG6050"
                        && diagnostic["cause"]
                            .as_str()
                            .is_some_and(|cause| cause.contains(expected))
                }),
            "{check:#}"
        );
    };
    reason(
        &["check", "--config", "other.toml"],
        "execution settings changed",
    );

    std::fs::write(root.join("new-source"), "new").unwrap();
    reason(&["check"], "audited source changed");
    common::git(root, &["add", "new-source"]);
    common::git(root, &["commit", "-qm", "changed source"]);
    reason(&["check"], "audited source changed");
}

#[test]
fn ambient_environment_cannot_make_a_saved_audit_fresh() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'read line < "$INPUT_CHOICE"']
owns = ["fixture-*"]
[target.t.audit]
strict = true
environment = ["INPUT_CHOICE"]
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    for name in ["fixture-one", "fixture-two"] {
        std::fs::write(root.join(name), "fixture\n").unwrap();
    }
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "audited inputs"]);

    let out = sample.run_env(
        &["audit", "t", "--json"],
        &[LIGHT_JOBS, ("INPUT_CHOICE", "fixture-one")],
    );
    let recorded: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(recorded["audit"]["clean_source"], true, "{recorded:#}");
    assert_eq!(recorded["audit"]["passed"], false, "{recorded:#}");
    assert!(
        recorded["audit"]["runs"][0]["inputs"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|input| { input["path"] == "fixture-one" && input["kind"] == "content" }),
        "{recorded:#}\n{}",
        fixture_audit_log(&sample, &recorded)
    );

    for env in [&[("INPUT_CHOICE", "fixture-two")][..], &[]] {
        let out = sample.run_env(&["check", "--json"], env);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| {
                    finding["code"] == "FG6050"
                        && finding["cause"]
                            .as_str()
                            .is_some_and(|why| why.contains("audit environment cannot be verified"))
                }),
            "{doc:#}"
        );
    }
}

#[test]
fn a_required_step_can_supply_output_without_supplying_input_evidence() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join("hidden"), "fixture\n").unwrap();
    std::fs::create_dir(root.join("out")).unwrap();
    // The existing workspace artifact exercises derived classification. The
    // current prepare supplies a second input in its own writable scratch.
    std::fs::write(root.join("out/result"), "fixture\n").unwrap();
    std::fs::write(root.join(".gitignore"), "/out/\n").unwrap();
    let config = format!(
        r#"{}
[audit.derived]
out = "prepare"
[step.prepare]
command = ["/bin/sh", "-ec", 'read value < hidden; printf "%s\n" "$value" > "$FASTGATE_RUN_DIR/prepared"']
outputs = ["out/**"]
[target.t]
runner = "command"
command = ["/bin/sh", "-ec", 'read result < out/result; test "$(cat "$FASTGATE_RUN_DIR/prepared")" = "$result"']
needs = ["prepare"]
[target.t.audit]
strict = true
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "step inputs"]);

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(3), "{audit:#}");
    assert_eq!(
        std::fs::read_to_string(root.join("out/result")).unwrap(),
        "fixture\n"
    );
    assert_eq!(audit["audit"]["passed"], false);
    let record = &audit["audit"]["runs"][0];
    assert!(
        record["inputs"].as_array().unwrap().iter().any(|input| {
            input["path"] == "out/result" && input["source"]["derived"]["producer"] == "prepare"
        }),
        "{audit:#}"
    );
    assert!(
        record["unkeyable"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| { reason["unobserved-step"] == "prepare" }),
        "{audit:#}"
    );
}

#[test]
fn composite_observations_name_the_parent_and_include_its_untraced_step() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("out")).unwrap();
    std::fs::write(root.join("out/result"), "fixture\n").unwrap();
    std::fs::write(root.join(".gitignore"), "/out/\n").unwrap();
    std::fs::write(root.join("hidden"), "fixture\n").unwrap();
    let mut config = format!(
        r#"{}
[audit.derived]
out = "prepare"
[step.prepare]
command = ["/bin/sh", "-ec", 'read value < hidden; printf "%s\n" "$value" > "$FASTGATE_RUN_DIR/prepared"']
outputs = ["out/**"]
[target.t]
runner = "parts"
parts = ["first", "whole"]
needs = ["prepare"]
[target.t.audit]
strict = true
"#,
        common::audit_system_roots()
    );
    for leaf in ["first", "whole"] {
        config.push_str(&format!(
            r#"
[target.{leaf}]
runner = "command"
selection = "opt-in"
command = ["/bin/sh", "-ec", 'read result < out/result; test "$(cat "$FASTGATE_RUN_DIR/prepared")" = "$result"']
[target.{leaf}.audit]
environment = []
"#
        ));
    }
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "composite fixture"]);

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(3), "{audit:#}");
    assert_eq!(
        std::fs::read_to_string(root.join("out/result")).unwrap(),
        "fixture\n"
    );
    let runs = audit["audit"]["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{audit:#}");
    for (record, lane) in runs.iter().zip(["first", "whole"]) {
        assert_eq!(record["identity"]["target"], "t", "{audit:#}");
        assert_eq!(record["identity"]["lane"], lane, "{audit:#}");
        assert!(
            record["unkeyable"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| { reason["unobserved-step"] == "prepare" }),
            "{audit:#}"
        );
    }
    let (check, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(3), "{check:#}");
    let findings = check["diagnostics"].as_array().unwrap();
    for leaf in ["first", "whole"] {
        assert!(
            findings.iter().any(|finding| {
                finding["cause"].as_str().is_some_and(|why| {
                    why.contains(&format!("target `{leaf}`")) && why.contains("UnobservedStep")
                })
            }),
            "{check:#}"
        );
    }
}

#[test]
fn external_aliases_are_distinct_and_checked_again_after_an_audit() {
    let sample = Sample::new();
    let external = sample.home.path().join("provider");
    let (left, right) = (external.join("left"), external.join("right"));
    let (a, b) = (
        sample.home.path().join("alias-a"),
        sample.home.path().join("alias-b"),
    );
    for directory in [&left, &right] {
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(directory.join("input"), "").unwrap();
    }
    std::fs::write(external.join("version"), "v1").unwrap();
    std::os::unix::fs::symlink(&left, &a).unwrap();
    std::os::unix::fs::symlink(&right, &b).unwrap();
    let config = format!(
        r#"{}
[audit.external.fixtures]
root = {external:?}
identity-file = "version"
aliases = [{a:?}, {b:?}]
[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test -f "$1/input" && test -f "$2/input"', "sh", {a:?}, {b:?}]
[target.t.audit]
strict = true
environment = []
"#,
        common::audit_system_roots()
    );
    let root = sample.dir.path();
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["commit", "-qam", "external providers"]);

    let (audit, _) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    let providers: std::collections::BTreeSet<_> = audit["audit"]["runs"][0]["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|input| input["path"] == "input")
        .filter_map(|input| input["source"]["external"]["provider"].as_str())
        .collect();
    assert_eq!(
        providers.len(),
        2,
        "{audit:#}\n{}",
        fixture_audit_log(&sample, &audit)
    );
    std::fs::remove_file(&a).unwrap();
    std::os::unix::fs::symlink(&right, &a).unwrap();

    let (check, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(3), "{check:#}");
    assert!(
        check["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "FG6050"
                    && diagnostic["cause"].as_str().is_some_and(|cause| {
                        cause.contains("external provider `fixtures:alias:")
                            && cause.contains("changed")
                    })
            }),
        "{check:#}"
    );
}

#[test]
fn an_audit_environment_assignment_is_rejected_without_persisting_its_value() {
    let sample = Sample::new();
    let value = "fixture-private-environment-value";
    let config = format!(
        r#"
[target.t]
runner = "command"
command = ["/bin/true"]
[target.t.audit]
environment = ["VALID_NAME", "TOKEN={value}"]
"#
    );
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(2), "{audit:#}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("must be variable names"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(value));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(value));
    assert!(!sample.home.path().join("fastgate/runs").exists());
}

#[test]
fn strict_audit_settings_do_not_trace_an_ordinary_run() {
    let sample = Sample::new();
    let command = r#"while read -r key value; do
  if [ "$key" = TracerPid: ]; then
    [ "$value" = 0 ]; exit $?
  fi
done < /proc/self/status
exit 2"#;
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", {command:?}]
[target.t.audit]
strict = true
environment = []
"#,
        common::audit_system_roots()
    );
    let root = sample.dir.path();
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["commit", "-qam", "audit fixture"]);

    let (run, out) = sample.json_env(&["run", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(0), "{run:#}");
    assert_eq!(run["targets"][0]["name"], "t", "{run:#}");
    assert_eq!(run["targets"][0]["status"], "passed", "{run:#}");
}

#[test]
fn a_provider_pipe_is_refused_and_the_explicit_audit_releases_its_lease() {
    let sample = Sample::new();
    let external = sample.home.path().join("provider");
    std::fs::create_dir(&external).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(external.join("identity"))
            .status()
            .unwrap()
            .success()
    );
    let config = format!(
        r#"
[audit.external.fixture]
root = {external:?}
identity-file = "identity"
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "touch payload-started"]
[target.t.audit]
strict = true
environment = []
"#
    );
    let root = sample.dir.path();
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["commit", "-qam", "provider fixture"]);

    let (audit, out) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(out.status.code(), Some(3), "{audit:#}");
    assert!(
        audit["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["code"] == "FG6050"
                    && finding["cause"]
                        .as_str()
                        .is_some_and(|why| why.contains("identity file is not a regular file"))
            }),
        "{audit:#}"
    );
    assert!(!root.join("payload-started").exists());
    let (queue, out) = sample.json(&["queue"]);
    assert!(out.status.success(), "{queue:#}");
    assert_eq!(
        queue["queue"]["running"],
        serde_json::json!([]),
        "{queue:#}"
    );
}

#[test]
fn a_stalled_audit_flush_returns_nonpass_and_releases_the_queue_lease() {
    let sample = Sample::new();
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("hold-flush.c");
    let library = fixture.path().join("hold-flush.so");
    std::fs::write(
        &source,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/audit_hold_flush.c"
        )),
    )
    .unwrap();
    assert!(
        std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-Wall", "-Wextra", "-Werror", "-o"])
            .arg(&library)
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    let marker = sample.home.path().join("publication-entered");
    let config = format!(
        r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "exit 0"]
[target.t.audit]
environment = []
"#,
        common::audit_system_roots()
    );
    let root = sample.dir.path();
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["commit", "-qam", "audit flush fixture"]);

    let out = sample.run_env(
        &["audit", "t", "--json"],
        &[
            LIGHT_JOBS,
            ("LD_PRELOAD", library.to_str().unwrap()),
            ("FG_TEST_AUDIT_FLUSH_MARKER", marker.to_str().unwrap()),
        ],
    );
    let audit: Value = serde_json::from_slice(&out.stdout).unwrap();
    let held_at = marker
        .metadata()
        .expect("audit reached the temporary-file fsync")
        .modified()
        .unwrap();
    assert!(
        held_at.elapsed().unwrap() < std::time::Duration::from_secs(7),
        "{audit:#}"
    );
    assert_eq!(out.status.code(), Some(3), "{audit:#}");
    assert!(
        audit["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["code"] == "FG6050"
                    && finding["cause"]
                        .as_str()
                        .is_some_and(|why| why.contains("audit publication timed out"))
            }),
        "{audit:#}"
    );
    let (queue, out) = sample.json(&["queue"]);
    assert!(out.status.success(), "{queue:#}");
    assert_eq!(
        queue["queue"]["running"],
        serde_json::json!([]),
        "{queue:#}"
    );
}

#[test]
fn a_configured_working_directory_anchors_observations_and_audit_freshness() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join(".gitignore"), "/active\n").unwrap();
    for dir in ["first", "second"] {
        let dir = root.join(dir);
        std::fs::create_dir(&dir).unwrap();
        let entry = dir.join("entry.sh");
        std::fs::write(&entry, "#!/bin/sh\nread line < input\n").unwrap();
        std::fs::set_permissions(entry, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("input"), "fixture\n").unwrap();
    }
    symlink("first", root.join("active")).unwrap();
    let config = format!(
        r#"{}
[target.t]
runner = "command"
cwd = "active"
command = ["./entry.sh"]
owns = ["first/**", "second/**"]
[target.t.audit]
strict = true
environment = []
"#,
        common::audit_system_roots()
    );
    std::fs::write(root.join("fastgate.toml"), config).unwrap();
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "configured working directory"]);

    let (audit, _) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(audit["audit"]["clean_source"], true, "{audit:#}");
    let inputs = audit["audit"]["runs"][0]["inputs"].as_array().unwrap();
    for (path, kind) in [("first/entry.sh", "executable"), ("first/input", "content")] {
        assert!(
            inputs
                .iter()
                .any(|entry| entry["path"] == path && entry["kind"] == kind),
            "{audit:#}"
        );
    }
    assert!(
        !inputs.iter().any(|entry| entry["path"] == "entry.sh"),
        "{audit:#}"
    );

    std::fs::remove_file(root.join("active")).unwrap();
    symlink("second", root.join("active")).unwrap();
    let (check, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(3), "{check:#}");
    assert!(
        check["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["code"] == "FG6050"
                    && finding["cause"]
                        .as_str()
                        .is_some_and(|why| why.contains("execution settings changed"))
            }),
        "{check:#}"
    );
}

#[test]
fn audit_text_shows_the_failed_cases_cause_and_rerun() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'printf "audit fixture failed\\n"; exit 1']
"#,
            common::audit_system_roots()
        ),
    )
    .unwrap();
    let out = sample.run_env(&["audit", "t"], &[LIGHT_JOBS]);
    let text = common::stdout(&out);
    assert_eq!(common::code(&out), 1, "{text}\n{}", common::stderr(&out));
    assert!(text.contains("FAIL t t"), "{text}");
    assert!(text.contains("the command exited 1"), "{text}");
    let log = text
        .lines()
        .find_map(|line| line.strip_prefix("log: "))
        .expect("run log");
    assert!(
        std::fs::read_to_string(log)
            .unwrap()
            .contains("audit fixture failed")
    );
    assert!(text.contains("rerun: fastgate run t"), "{text}");
}
