//! Who started a run: every view says it, and a pass goes from one agent to another.

use super::reuse::{PROBE, Project, UNIT, app};
use crate::common::{
    EXEC_FIXTURE_MEMORY, assert_json_exit, assert_reused, code, conforms, stderr, write_script,
};
use serde_json::Value;

/// The variables that one agent or another gives its shell.
const SHELL_DEFAULTS: [&str; 6] = [
    "NO_COLOR",
    "GIT_PAGER",
    "GH_PAGER",
    "GIT_EDITOR",
    "COREPACK_ENABLE_AUTO_PIN",
    "NoDefaultCurrentDirectoryInExePath",
];

impl Project {
    /// `fastgate <args>` under a program named `agent`, which the kernel names by its file.
    fn under(&self, agent: &str, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let program = self.sample.home.path().join(agent);
        write_script(&program, "#!/bin/sh\n\"$@\"\nexit $?\n");
        let ours = self.sample.kept_command();
        let mut command = std::process::Command::new(program);
        command.arg(ours.get_program()).args(args);
        command.current_dir(self.sample.dir.path());
        for (name, value) in ours.get_envs() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        // What the shell around these tests sets is not what the agent set.
        for name in SHELL_DEFAULTS {
            command.env_remove(name);
        }
        let command = command.envs(env.iter().copied());
        command.output().expect("the agent runs")
    }
}

#[track_caller]
fn is_by(starter: &Value, name: &str) {
    assert_eq!(starter["kind"], "agent", "{starter}");
    assert_eq!(starter["name"], name, "{starter}");
    let key = starter["session"].as_str().unwrap_or_default();
    assert_eq!(key.len(), 16, "{starter}");
}

#[test]
fn a_run_names_the_nearest_agent_and_another_agent_reuses_its_pass() {
    let project = Project::new("", &app(""), PROBE);
    let run = ["run", "--json", UNIT];
    // What an agent around it set does not hide the nearer one.
    let first = project.under("codex", &run, &[("CLAUDECODE", "1")]);
    let first = assert_json_exit(&first, 0);
    is_by(&first["started_by"], "Codex");
    conforms(&project.sample, &["run"], &first);
    let last = assert_json_exit(&project.invoke(&["last", "--json"], &[]), 0);
    assert_eq!(last["last"]["report"]["started_by"], first["started_by"]);

    let marks = [("AI_AGENT", "new-one"), ("AGENT", "amp"), ("CRUSH", "1")];
    let second = assert_json_exit(&project.under("agy", &run, &marks), 0);
    is_by(&second["started_by"], "Antigravity");
    assert_reused(&second, &[UNIT]);
    assert_eq!(project.count(), 1);

    let status = project.invoke(&["status", "--machine", "--json"], &[]);
    let status = assert_json_exit(&status, 0);
    conforms(&project.sample, &["status"], &status);
    let runs = status["status"]["commands"]["runs"].as_array();
    let by: Vec<&Value> = runs
        .expect("runs")
        .iter()
        .map(|r| &r["started_by"])
        .collect();
    assert_eq!(by, [&second["started_by"], &first["started_by"]]);
}

#[test]
fn the_queue_names_who_started_what_runs() {
    let project = Project::new("", &app(""), PROBE);
    let fastgate = env!("CARGO_BIN_EXE_fastgate");
    let look = format!("'{fastgate}' queue --json > queue.json && '{fastgate}' queue > queue.txt");
    let args = [
        "queue",
        "exec",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "sh",
        "-c",
        &look,
    ];
    let out = project.under("codex", &args, &[]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let read = |name| std::fs::read_to_string(project.sample.dir.path().join(name)).expect(name);
    let queue: Value = serde_json::from_str(&read("queue.json")).expect("a document");
    conforms(&project.sample, &["queue"], &queue);
    is_by(&queue["queue"]["running"][0]["started_by"], "Codex");
    // The version stands beside it, for the live view's details of a run that goes on.
    let version = &queue["queue"]["running"][0]["fastgate"];
    assert_eq!(*version, crate::common::product_version());
    let text = read("queue.txt");
    assert!(text.contains(", started by Codex"), "{text}");
}

#[test]
fn an_agents_shell_defaults_leave_the_check_but_a_users_editor_counts() {
    let run = ["run", "--json", UNIT];
    let project = Project::new("", &app(""), PROBE);
    let editor = |value| {
        let env = [("GIT_EDITOR", value), ("COREPACK_ENABLE_AUTO_PIN", "0")];
        assert_json_exit(&project.under("claude", &run, &env), 0)
    };
    editor("true");
    project.assert_seen(&[("GIT_EDITOR", None), ("COREPACK_ENABLE_AUTO_PIN", None)]);
    let changed = editor("vim");
    assert_eq!(
        changed["targets"][0]["cache"]["state"], "fresh",
        "{changed}"
    );
    project.assert_seen(&[("GIT_EDITOR", Some("vim"))]);
    assert_reused(&editor("vim"), &[UNIT]);

    for mode in ["inherit", "strict"] {
        let checks =
            format!("checks: {{ variables: {{ mode: {mode}, keep: [GIT_PAGER, CODEX_HOME] }} }}\n");
        let kept = Project::new(&checks, &app(""), PROBE);
        let vars = [
            ("GIT_PAGER", "cat"),
            ("GH_PAGER", "cat"),
            ("CODEX_HOME", "/agent-home"),
            ("CODEX_SQLITE_HOME", "/agent-state"),
        ];
        assert_json_exit(&kept.under("codex", &run, &vars), 0);
        kept.assert_seen(&[
            ("GIT_PAGER", Some("cat")),
            ("GH_PAGER", None),
            ("CODEX_HOME", Some("/agent-home")),
            ("CODEX_SQLITE_HOME", None),
        ]);
    }
}
