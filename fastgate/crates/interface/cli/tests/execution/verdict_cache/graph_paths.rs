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
