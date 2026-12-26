//! `plan`, `why`, `--cache-shadow`, native checks, custom checks, and the gate under `decide`.

use super::whole::{CHECK, CUSTOM, Project};
use crate::common::{Sample, assert_json_exit, commit, stdout, target};
use serde_json::Value;
use std::fs;

fn selected_names(plan: &Value) -> Vec<String> {
    plan["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn plan_and_why_changed_ask_the_graph_for_resource_bound_targets() {
    let sample = Sample::new();
    sample.machine("cpu=2 memory=8GiB");
    sample.write("src/a.txt", "one");
    sample.write("seed.txt", "seed-1");
    sample.write("other.txt", "other-1");
    sample.config(&[
        (
            "resources/seed.yaml",
            "services:\n  main: { run: ['true'], cleanup: ['true'], reads: [seed.txt] }\n",
        ),
        (
            "boundaries/all.yaml",
            concat!(
                "paths: ['src/**']\n",
                "custom:\n",
                "  bound: { type: test, run: [sh, -c, 'cat src/a.txt >/dev/null'], reads: ['src/**'], resources: [seed] }\n",
            ),
        ),
        ("boundaries/other.yaml", "paths: [other.txt]\n"),
    ]);
    commit(sample.dir.path(), "resource bound project");

    let run = || {
        assert_json_exit(
            &sample
                .kept_command()
                .args(["run", "--json", "all.bound"])
                .output()
                .expect("run"),
            0,
        )
    };
    let plan = || {
        assert_json_exit(
            &sample
                .kept_command()
                .args(["plan", "--changed", "HEAD", "--json"])
                .output()
                .expect("plan"),
            0,
        )
    };
    let why_doc = || {
        assert_json_exit(
            &sample
                .kept_command()
                .args(["why", "all.bound", "--changed", "HEAD", "--json"])
                .output()
                .expect("why"),
            0,
        )
    };
    let why_selected = || {
        let doc = why_doc();
        (
            doc["explanation"]["selection"]["selected"]
                .as_bool()
                .expect("selected flag"),
            doc,
        )
    };

    run();
    sample.write("other.txt", "other-2");

    let p1 = plan();
    assert!(
        selected_names(&p1).is_empty(),
        "graph alone must confirm all.bound in plan --changed: {p1:#}"
    );
    let (sel1, w1) = why_selected();
    assert!(
        !sel1,
        "graph alone must confirm all.bound in why --changed: {w1:#}"
    );

    run();
    fs::remove_dir_all(sample.home.path().join("fastgate/run-graphs")).expect("drop graph");
    let p2 = plan();
    assert_eq!(
        selected_names(&p2),
        vec!["all.bound".to_owned()],
        "missing graph must select all.bound: {p2:#}"
    );
    let (sel2, w2) = why_selected();
    assert!(
        sel2,
        "missing graph must select all.bound in why --changed: {w2:#}"
    );
}

#[test]
fn cache_shadow_asks_the_graph_and_why_reports_its_decision() {
    let project = Project::custom(CUSTOM);
    project.fresh("first run");

    let shadow = || {
        assert_json_exit(
            &project
                .sample
                .kept_command()
                .args(["run", "--cache-shadow", "--json", CHECK])
                .output()
                .expect("shadow"),
            0,
        )
    };
    let why = || {
        stdout(
            &project
                .sample
                .kept_command()
                .args(["why", CHECK])
                .output()
                .expect("why"),
        )
    };

    let report = shadow();
    assert_eq!(
        target(&report, CHECK)["shadow"]["would_reuse"],
        true,
        "shadow mode must ask the graph when deciding: {report}"
    );
    let text = why();
    assert!(text.contains("origin run "), "{text}");
    assert!(!text.contains("would have"), "{text}");

    let report = shadow();
    assert_eq!(
        target(&report, CHECK)["shadow"]["would_reuse"],
        true,
        "{report}"
    );
    let text = why();
    assert!(text.contains("origin run "), "{text}");
    assert!(!text.contains("would have"), "{text}");
}

#[test]
fn reuse_whole_narrowed_check_answers_from_graph_with_a_filter() {
    use crate::common::assert_reused;
    use crate::common::cargo::{generate_lockfile, write_workspace};

    let sample = Sample::with_config(&[(
        "boundaries/all.yaml",
        concat!(
            "language: rust\n",
            "paths: ['alpha/**', Cargo.toml, Cargo.lock]\n",
            "lint: false\n",
            "format: false\n",
            "typecheck: false\n",
            "test:\n",
            "  unit: { reuse: whole }\n",
        ),
    )]);
    sample.write(".gitignore", "target\n");
    write_workspace(
        sample.dir.path(),
        &[("alpha", "", "#[test]\nfn ok() {}\n#[test]\nfn other() {}\n")],
    );
    generate_lockfile(sample.dir.path());
    commit(sample.dir.path(), "reuse whole project");

    // 1. Prime whole target.
    assert_json_exit(
        &sample
            .kept_command()
            .args(["run", "--json", "all.unit"])
            .output()
            .expect("whole run"),
        0,
    );

    // 3. Narrowed run (--filter) must reuse the whole-target green from the graph.
    let narrowed = assert_json_exit(
        &sample
            .kept_command()
            .args(["run", "--filter", "ok", "--json", "all.unit"])
            .output()
            .expect("filtered run"),
        0,
    );
    assert_reused(&narrowed, &["all.unit"]);
}

fn assert_gate_all_reused(gate: &Value, expected_min: usize) {
    assert!(
        gate["lease"].is_null(),
        "whole gate must reuse from graph alone without taking a lease: {gate:#}"
    );
    let mut reused_checks = 0usize;
    for rung in gate["rungs"].as_array().expect("rungs") {
        let details = &rung["details"];
        let rows = details["units"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(details["targets"].as_array().into_iter().flatten())
            .chain(
                details["commands"]["targets"]
                    .as_array()
                    .into_iter()
                    .flatten(),
            );
        for row in rows {
            assert_eq!(
                row["cache"]["state"], "reused",
                "gate rung must reuse from graph alone: {rung:#}"
            );
            reused_checks += 1;
        }
    }
    assert!(
        reused_checks >= expected_min,
        "expected >={expected_min} native + custom checks reused, got {reused_checks}: {gate:#}"
    );
}

#[test]
fn lint_format_typecheck_and_custom_checks_are_decided_by_the_graph() {
    use crate::common::cargo::{generate_lockfile, write_workspace};

    let sample = Sample::with_config(&[(
        "boundaries/all.yaml",
        concat!(
            "language: rust\n",
            "paths: ['alpha/**', Cargo.toml, Cargo.lock]\n",
            "format: false\n",
            "custom:\n",
            "  lint_custom: { type: lint, run: [sh, -c, 'cat alpha/src/lib.rs >/dev/null'], reads: ['alpha/**'] }\n",
            "  typecheck_custom: { type: typecheck, run: [sh, -c, 'cat alpha/src/lib.rs >/dev/null'], reads: ['alpha/**'] }\n",
            "  check_custom: { type: check, run: [sh, -c, 'cat alpha/src/lib.rs >/dev/null'], reads: ['alpha/**'] }\n",
        ),
    )]);
    sample.write(".gitignore", "target\n");
    write_workspace(sample.dir.path(), &[("alpha", "", "#[test]\nfn ok() {}\n")]);
    generate_lockfile(sample.dir.path());
    commit(sample.dir.path(), "lint format typecheck and custom checks");
    sample.write("alpha/src/lib.rs", "// changed\n#[test]\nfn ok() {}\n");

    let run_cmd = |args: &[&str]| {
        assert_json_exit(
            &sample
                .kept_command()
                .env("FG_TEST_COLD_MEMORY_MIB", "2048")
                .args(args)
                .output()
                .expect("command runs"),
            0,
        )
    };
    let check_unit = |doc: &Value, expected_state: &str| {
        let units = doc["units"]
            .as_array()
            .or_else(|| doc["targets"].as_array())
            .expect("units or targets");
        assert!(!units.is_empty(), "{doc:#}");
        for row in units {
            assert_eq!(
                row["cache"]["state"], expected_state,
                "expected {expected_state}: {doc:#}"
            );
        }
    };

    let lint = &["lint", "all.lint", "--json"][..];
    let gate = &["gate", "--json"][..];

    // 1. Prime native lint (Clippy), custom lint, custom typecheck, custom check, and test (via gate).
    run_cmd(lint);
    run_cmd(gate);

    check_unit(&run_cmd(lint), "reused");
    let gate_reused = run_cmd(gate);
    assert_gate_all_reused(&gate_reused, 5);

    sample.write("alpha/src/lib.rs", "// edit\n#[test]\nfn ok() {}\n");
    run_cmd(lint);
    run_cmd(gate);
    fs::remove_dir_all(sample.home.path().join("fastgate/run-graphs")).expect("drop graph");
    check_unit(&run_cmd(lint), "fresh");
    let gate_fresh = run_cmd(gate);
    for rung_name in ["typecheck", "check"] {
        let rung = gate_fresh["rungs"]
            .as_array()
            .expect("rungs")
            .iter()
            .find(|rung| rung["name"] == rung_name)
            .expect("rung");
        let rows = rung["details"]["commands"]["targets"]
            .as_array()
            .or_else(|| rung["details"]["targets"].as_array())
            .expect("custom targets");
        assert!(!rows.is_empty(), "{rung:#}");
        for row in rows {
            assert_eq!(
                row["cache"]["state"], "fresh",
                "custom {rung_name} in gate must run fresh when graph is deleted: {rung:#}"
            );
        }
    }
}

fn agent_project(settings: &str) -> Sample {
    use crate::common::cargo::{generate_lockfile, write_workspace};
    let sample = Sample::with_config(&[
        ("fastgate.yaml", settings),
        (
            "boundaries/all.yaml",
            concat!(
                "language: rust\npaths: ['alpha/**', Cargo.toml, Cargo.lock]\n",
                "format: false\ntest:\n  unit: { programs: [lib] }\n",
                "custom:\n",
                "  types: { type: typecheck, run: [sh, -c, 'cat alpha/src/lib.rs >/dev/null'], reads: ['alpha/**'] }\n",
                "  layout: { type: check, run: [sh, -c, 'test -f alpha/src/lib.rs'], reads: ['alpha/**'], wrap: [sh, -c, 'export PATH=/usr/bin:$PATH; exec \"$0\" \"$@\"'] }\n",
            ),
        ),
    ]);
    sample.write(".gitignore", "target\n");
    write_workspace(sample.dir.path(), &[("alpha", "", "#[test]\nfn ok() {}\n")]);
    generate_lockfile(sample.dir.path());
    fs::remove_dir_all(sample.dir.path().join(".fastgate-settings")).unwrap();
    commit(sample.dir.path(), "agent project");
    sample
}

#[test]
fn agents_share_passes_with_a_plain_shell_and_a_second_worktree() {
    agent_gate("checks: { variables: { mode: strict } }\n");
}

#[test]
fn agents_share_passes_in_the_default_inherited_environment() {
    agent_gate("");
}

const CODEX: &[(&str, &str)] = &[
    ("CODEX_THREAD_ID", "thread"),
    ("CODEX_TOOL_CALL_ID", "call"),
    ("CODEX_VERSION", "0.180.0"),
    ("CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS", "1"),
    ("GIT_PAGER", "cat"),
    ("GH_PAGER", "cat"),
    ("NO_COLOR", "1"),
];
const CLAUDE: &[(&str, &str)] = &[
    ("CLAUDECODE", "1"),
    ("CLAUDE_CODE_SESSION_ID", "session"),
    ("GIT_EDITOR", "true"),
    ("COREPACK_ENABLE_AUTO_PIN", "0"),
    ("NoDefaultCurrentDirectoryInExePath", "1"),
];

fn shell(sample: &Sample, agent: Option<&std::path::Path>) -> std::process::Command {
    let home = sample.home.path();
    let mut command = sample.kept_command();
    for &(name, _) in CODEX.iter().chain(CLAUDE) {
        command.env_remove(name);
    }
    if let Some(folder) = agent {
        let path = std::env::var_os("PATH").unwrap();
        let entries = std::iter::once(folder.to_owned()).chain(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(entries).unwrap());
        if folder.starts_with(home.join("custom")) {
            command
                .envs(CODEX.iter().copied())
                .env("CODEX_HOME", home.join("custom"))
                .env("CODEX_SQLITE_HOME", home.join("state"));
        } else {
            command
                .envs(CLAUDE.iter().copied())
                .env("CLAUDE_CONFIG_DIR", home.join("custom-guard"));
        }
    }
    command
}

fn agent_gate(settings: &str) {
    use crate::common::{git, write_script};
    let sample = agent_project(settings);
    let home = sample.home.path();
    let codex = home.join("custom/tmp/session");
    let guard = home.join("custom-guard/bin");
    fs::create_dir_all(&codex).unwrap();
    fs::create_dir_all(&guard).unwrap();
    write_script(&guard.join("rm"), "#!/bin/sh\nexit 1\n");
    let gate = |tree: &std::path::Path, mut command: std::process::Command| {
        command
            .current_dir(tree)
            .env("FG_TEST_COLD_MEMORY_MIB", "4096");
        let out = command.args(["gate", "--all", "--json"]).output().unwrap();
        assert_json_exit(&out, 0)
    };
    let root = sample.dir.path();
    let from = |folder| shell(&sample, folder);
    gate(root, from(Some(&codex)));
    let mut newer = from(Some(&codex));
    newer
        .env("CODEX_VERSION", "1.2.3")
        .env("CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS", "0");
    assert_gate_all_reused(&gate(root, newer), 4);
    assert_gate_all_reused(&gate(root, from(Some(&guard))), 4);
    assert_gate_all_reused(&gate(root, from(None)), 4);
    let other = home.join("other");
    git(
        root,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    assert_gate_all_reused(&gate(&other, from(None)), 4);
}
