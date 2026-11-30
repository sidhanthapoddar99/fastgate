//! Exercise the real descendant recorder and the selection check across separate invocations.

mod common;

use common::Sample;
use serde_json::Value;

#[test]
fn a_childs_hidden_input_survives_failure_and_fails_strict_check() {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join("planted"), "fixture input\n").unwrap();
    common::git(root, &["add", "planted"]);
    std::fs::write(
        root.join("fast-gate.toml"),
        format!(
            r#"{}
[target.t]
runner = "command"
command = ["/bin/sh", "-c", "/bin/sh -c 'read fixture < planted'; exit 12"]
owns = ["fast-gate.toml"]
[target.t.audit]
strict = true
environment = ["PATH", "MISSING_FIXTURE_SETTING"]
"#,
            common::audit_system_roots()
        ),
    )
    .unwrap();

    let (audit, out) = sample.json(&["audit", "t"]);
    assert_eq!(out.status.code(), Some(1), "{audit:#}");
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
    assert_eq!(out.status.code(), Some(1), "{check:#}");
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
    std::fs::write(root.join("fast-gate.toml"), config).unwrap();

    let (audit, out) = sample.json(&["audit", "t"]);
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
fn a_failing_target_can_still_have_a_complete_inventory() {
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
    std::fs::write(sample.dir.path().join("fast-gate.toml"), config).unwrap();

    let (audit, out) = sample.json(&["audit", "t"]);
    assert_eq!(out.status.code(), Some(1), "{audit:#}");
    assert_eq!(audit["audit"]["passed"], true);
    let (check, out) = sample.json(&["check"]);
    assert_eq!(out.status.code(), Some(0), "{check:#}");
}
