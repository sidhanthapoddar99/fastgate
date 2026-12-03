use crate::common::{LIGHT_JOBS, Sample, code, stdout};
use serde_json::Value;

#[test]
#[ignore = "requires the user systemd manager"]
fn inherited_session_changes_reuse_a_pass_but_a_test_input_change_misses() {
    let sample = fixture(
        r#"[target.t]
runner = "command"
cache-inputs = "declared"
owns = ["input.txt"]
command = ["/bin/sh", "-c", 'case "$TEST_RESULT" in pass|also-pass) exit 0;; *) exit 1;; esac']
"#,
    );
    let run = |shell, result| run(&sample, shell, result, false, None);
    let first = run("shell-a", "pass");
    assert_eq!(first["exit_code"], 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");
    let repeat = run("shell-b", "pass");
    assert_eq!(repeat["cache"][0]["decision"], "hit", "{repeat}");
    let changed = run("shell-b", "also-pass");
    assert_eq!(changed["exit_code"], 0, "{changed}");
    assert_eq!(changed["cache"][0]["decision"], "miss", "{changed}");
    let failed = run("shell-b", "fail");
    assert_eq!(failed["exit_code"], 1, "{failed}");
    assert_eq!(
        failed["cache"][0]["why"], "the run did not pass",
        "{failed}"
    );
}

#[test]
#[ignore = "requires the user systemd manager"]
fn stripped_names_are_absent_even_with_reuse_bypassed() {
    let sample = fixture(
        r#"[cache]
strip-session-env = ["PROJECT_SESSION"]
[step.verify]
command = ["/bin/sh", "-c", 'test -z "${HC_TERMINAL_ID+x}${PROJECT_SESSION+x}" && test "$INVOCATION_ID" = step']
env = { INVOCATION_ID = "step" }
inputs = ["input.txt"]
[target.t]
runner = "command"
needs = ["verify"]
cache-inputs = "declared"
owns = ["input.txt"]
command = ["/bin/sh", "-c", 'test "$HC_TERMINAL_ID" = explicit && test "$INVOCATION_ID" = target && test -z "${OSC7577_TOKEN+x}${__MISE_SESSION+x}${PROJECT_SESSION+x}"']
env = { HC_TERMINAL_ID = "explicit", INVOCATION_ID = "target" }
"#,
    );
    let out = sample.run_env(
        &["check"],
        &[("HC_TERMINAL_ID", "hidden"), ("TEST_RESULT", "hidden")],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("TEST_RESULT"));
    assert!(!stdout(&out).contains("hidden"));
    let run = |shell, bypass| run(&sample, shell, "pass", bypass, Some(shell));
    let first = run("shell-a", false);
    assert_eq!(first["exit_code"], 0, "{first}");
    let repeat = run("shell-b", false);
    assert_eq!(repeat["cache"][0]["decision"], "hit", "{repeat}");
    let bypass = run("shell-c", true);
    assert_eq!(bypass["exit_code"], 0, "{bypass}");
    assert_eq!(bypass["cache"][0]["decision"], "bypassed", "{bypass}");
}

#[test]
fn inherited_shell_depth_and_unit_invocation_are_removed_from_the_workload() {
    let sample = fixture(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", '''
test "${SHLVL:-0}" -lt 8 || { echo inherited-shell-depth; exit 1; }
test -z "${INVOCATION_ID+x}" || { echo inherited-or-generated-invocation; exit 1; }
''']
"#,
    );
    let (doc, out) = sample.json_env(
        &["run", "--no-cache", "t"],
        &[
            LIGHT_JOBS,
            ("SHLVL", "8"),
            ("INVOCATION_ID", "fixture-unit"),
        ],
    );
    let log = doc["targets"][0]["log"].as_str().unwrap();
    assert_eq!(
        code(&out),
        0,
        "{doc}\n{}",
        std::fs::read_to_string(log).unwrap()
    );
}

#[test]
#[ignore = "requires the user systemd manager"]
fn inherited_lease_slots_are_keyed_when_no_named_slots_are_granted() {
    let sample = fixture(
        r#"[target.t]
runner = "command"
cache-inputs = "declared"
owns = ["input.txt"]
command = ["/bin/sh", "-c", 'test -n "$FASTGATE_LEASE_SLOTS"']
"#,
    );
    for slots in ["fixture=1", "fixture=2"] {
        let (doc, out) = sample.json_env(
            &["run", "--cache", "--why", "t"],
            &[
                LIGHT_JOBS,
                ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
                ("FASTGATE_LEASE_SLOTS", slots),
            ],
        );
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "miss", "{doc}");
    }
}

fn fixture(config: &str) -> Sample {
    let sample = Sample::new();
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    std::fs::write(sample.dir.path().join("input.txt"), "test input").unwrap();
    sample
}

fn run(sample: &Sample, shell: &str, result: &str, bypass: bool, project: Option<&str>) -> Value {
    let option = if bypass { "--no-cache" } else { "--cache" };
    let mut env = vec![
        LIGHT_JOBS,
        ("FASTGATE_GUARD", "required"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("HC_SCOPE", shell),
        ("HC_TERMINAL_ID", shell),
        ("OSC7577_TOKEN", shell),
        ("__MISE_SESSION", shell),
        ("INVOCATION_ID", shell),
        ("TEST_RESULT", result),
    ];
    env.extend(project.map(|session| ("PROJECT_SESSION", session)));
    let (doc, out) = sample.json_env(&["run", option, "--why", "t"], &env);
    assert_eq!(doc["exit_code"], code(&out), "{doc}");
    doc
}
