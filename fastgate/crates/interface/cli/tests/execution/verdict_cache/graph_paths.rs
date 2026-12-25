//! `plan`, `why`, `--cache-shadow`, native checks, custom checks, and the gate under `decide`.

use super::untold::home;
use super::whole::{CHECK, CUSTOM, Project};
use crate::common::{Sample, assert_json_exit, commit, stdout, target};
use serde_json::Value;
use std::fs;
use std::path::Path;

fn delete_passes(folder: &Path) -> usize {
    let entries = fs::read_dir(folder).expect("a folder").flatten();
    let deleted = entries.map(|entry| match entry.path() {
        path if path.is_dir() => delete_passes(&path),
        path if entry.file_name().to_string_lossy().starts_with("pass-") => {
            fs::remove_file(path).expect("deleted");
            1
        }
        _ => 0,
    });
    deleted.sum()
}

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
    sample.lets_the_graph_decide();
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

    // 1. Only the run graph holds the green (old passes deleted): plan and why must omit all.bound.
    let cache = sample.home.path().join("fastgate/cache");
    assert!(delete_passes(&cache) > 0, "old pass existed");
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

    // 2. Restore both, then remove the run graph while keeping old passes: plan and why must NOT
    // omit all.bound (that would be a wrong green under decide).
    run();
    fs::remove_dir_all(sample.home.path().join("fastgate/run-graphs")).expect("drop graph");
    let p2 = plan();
    assert_eq!(
        selected_names(&p2),
        vec!["all.bound".to_owned()],
        "missing graph must select all.bound even when old pass exists: {p2:#}"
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
    project.sample.lets_the_graph_decide();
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

    // With old passes deleted, shadow mode under decide must still see the graph's green.
    assert!(delete_passes(&home(&project).join("cache")) > 0);
    let report = shadow();
    assert_eq!(
        target(&report, CHECK)["shadow"]["would_reuse"],
        true,
        "shadow mode must ask the graph when deciding: {report}"
    );
    let text = why();
    assert!(
        text.contains("run graph: reused the result of run "),
        "{text}"
    );
    assert!(!text.contains("would have"), "{text}");

    // With both passes and graph present, why after shadow must still speak of the graph's decision.
    let report = shadow();
    assert_eq!(
        target(&report, CHECK)["shadow"]["would_reuse"],
        true,
        "{report}"
    );
    let text = why();
    assert!(
        text.contains("run graph: reused the result of run "),
        "{text}"
    );
    assert!(!text.contains("would have"), "{text}");
}

#[test]
fn reuse_whole_narrowed_check_answers_from_graph_without_old_passes() {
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
    sample.lets_the_graph_decide();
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

    // 2. Delete old passes; only the run graph holds the whole-target green.
    let cache = sample.home.path().join("fastgate/cache");
    assert!(delete_passes(&cache) > 0, "old pass existed");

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
    sample.lets_the_graph_decide();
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
            assert_eq!(row["cache"]["graph"]["decided"], true, "{doc:#}");
        }
    };

    let lint = &["lint", "all.lint", "--json"][..];
    let gate = &["gate", "--json"][..];

    // 1. Prime native lint (Clippy), custom lint, custom typecheck, custom check, and test (via gate).
    run_cmd(lint);
    run_cmd(gate);

    // 2. Delete all old passes: graph alone must reuse native lint and all custom checks.
    let cache = sample.home.path().join("fastgate/cache");
    assert!(delete_passes(&cache) > 0, "old passes existed");
    check_unit(&run_cmd(lint), "reused");
    let gate_reused = run_cmd(gate);
    assert!(
        gate_reused["lease"].is_null(),
        "whole gate must reuse from graph alone without taking a lease: {gate_reused:#}"
    );
    let mut reused_checks = 0usize;
    for rung in gate_reused["rungs"].as_array().expect("rungs") {
        let details = &rung["details"];
        for key in ["units", "targets"] {
            if let Some(rows) = details[key].as_array() {
                for row in rows {
                    assert_eq!(
                        row["cache"]["state"], "reused",
                        "gate rung must reuse from graph alone: {rung:#}"
                    );
                    reused_checks += 1;
                }
            }
        }
        if let Some(rows) = details["commands"]["targets"].as_array() {
            for row in rows {
                assert_eq!(
                    row["cache"]["state"], "reused",
                    "custom check in gate must reuse from graph alone: {rung:#}"
                );
                reused_checks += 1;
            }
        }
    }
    assert!(
        reused_checks >= 5,
        "expected >=5 native + custom checks reused, got {reused_checks}: {gate_reused:#}"
    );

    // 3. Re-prime both stores, then remove run-graphs while keeping old passes:
    // every check must run fresh (old passes must not decide under decide).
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
