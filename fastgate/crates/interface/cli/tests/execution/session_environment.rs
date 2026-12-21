mod git_local;
#[cfg(unix)]
mod hidden_path;
mod overrides;
mod reuse;
mod starter;
mod strict;

use crate::common::{LIGHT_JOBS, Sample, code, stdout};

#[test]
fn systemd_unit_changes_reuse_the_pass_but_a_project_setting_still_reruns() {
    use reuse::{PROBE, Project, RUST_TARGET};

    let project = Project::new(RUST_TARGET, PROBE);
    let variables = |watch, port| [("MEMORY_PRESSURE_WATCH", watch), ("LISTEN_PORT", port)];
    let (exit, first) =
        project.run_target("rust", &[], &variables("/unit-a/memory.pressure", "8000"));
    assert_eq!(exit, 0, "{first}");
    project.assert_reuses_origin(
        "rust",
        &variables("/unit-b/memory.pressure", "8000"),
        first["run_id"].as_str().unwrap(),
    );
    let (exit, changed) =
        project.run_target("rust", &[], &variables("/unit-b/memory.pressure", "8001"));
    assert_eq!(exit, 0, "{changed}");
    assert_eq!(project.count(), 2, "{changed}");
    project.assert_seen(&[
        ("LISTEN_PORT", Some("8001")),
        ("MEMORY_PRESSURE_WATCH", None),
    ]);
}

#[test]
fn stripped_names_are_absent_in_prepare_and_run() {
    let sample = fixture(
        r#"[cache]
strip-session-env = ["PROJECT_SESSION"]
[step.verify]
command = ["/bin/sh", "-c", 'test -z "${HC_TERMINAL_ID+x}${PROJECT_SESSION+x}" && test "$INVOCATION_ID" = step']
env = { INVOCATION_ID = "step" }
inputs = ["input.txt"]
[boundary.lane-t]
paths = ["input.txt"]
[target.t]
runner = "command"
needs = ["verify"]
cache-inputs = "declared"
boundary = 'lane-t'
command = ["/bin/sh", "-c", 'test "$HC_TERMINAL_ID" = explicit && test "$INVOCATION_ID" = target && test -z "${OSC7577_TOKEN+x}${__MISE_SESSION+x}${PROJECT_SESSION+x}"']
env = { HC_TERMINAL_ID = "explicit", INVOCATION_ID = "target" }
"#,
    );
    let out = sample.run_env(
        &["check"],
        &[("HC_TERMINAL_ID", "hidden"), ("TEST_RESULT", "hidden")],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("HC_TERMINAL_ID"), "{}", stdout(&out));
    assert!(!stdout(&out).contains("TEST_RESULT"), "{}", stdout(&out));
    assert!(!stdout(&out).contains("hidden"), "{}", stdout(&out));
    let (doc, out) = sample.json_env(
        &["run", "t"],
        &[
            LIGHT_JOBS,
            ("PROJECT_SESSION", "parent"),
            ("HC_TERMINAL_ID", "hidden"),
            ("INVOCATION_ID", "parent"),
        ],
    );
    assert_eq!(code(&out), 0, "{doc}");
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
        &["run", "t"],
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
fn fastgate_starts_from_paths_containing_equals_and_space() {
    let sample = fixture(
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test -z "${INVOCATION_ID+x}"']
"#,
    );
    let bin_root = tempfile::tempdir().unwrap();
    let home = sample.home.path().join("fastgate");
    for folder in ["a=b", "a b"] {
        let dir = bin_root.path().join(folder);
        std::fs::create_dir(&dir).unwrap();
        let copy = dir.join("fastgate");
        // `cp` writes the program, not this process: a child that another test starts during the
        // write would hold the file open, and starting it would fail with "text file busy".
        let copied = std::process::Command::new("cp")
            .arg(env!("CARGO_BIN_EXE_fastgate"))
            .arg(&copy)
            .status()
            .unwrap();
        assert!(copied.success(), "{copied}");
        let (made, _rt) = crate::common::fixture::command(sample.dir.path(), &home);
        let mut cmd = std::process::Command::new(&copy);
        cmd.current_dir(sample.dir.path());
        for (k, v) in made.get_envs() {
            match v {
                Some(v) => {
                    cmd.env(k, v);
                }
                None => {
                    cmd.env_remove(k);
                }
            }
        }
        let out = cmd
            .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
            .args(["run", "--json", "--no-cache", "t"])
            .output()
            .unwrap();
        assert_eq!(
            code(&out),
            0,
            "{folder}: stdout={}\nstderr={}",
            stdout(&out),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn fixture(config: &str) -> Sample {
    let sample = Sample::new();
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
    std::fs::write(sample.dir.path().join("input.txt"), "test input").unwrap();
    sample
}
