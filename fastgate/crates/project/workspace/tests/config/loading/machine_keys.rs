//! `check-updates` and `run-graph`: keys that hold for the whole computer, so only its home sets
//! them and no project's result can rest on them.

use crate::config::common::{Setup, TARGET};
use crate::config::form::{MAIN, Project};
use fastgate_workspace::config::global::RunGraph;
use fastgate_workspace::config::show::{effective, global};
use fastgate_workspace::config::{Loaded, check_updates, load_global, run_graph};

const API: (&str, &str) = (
    ".fastgate/boundaries/api.yaml",
    "paths: ['**']\ncustom:\n  unit: { type: test, run: [make, unit] }\n",
);

fn with_home(text: &str) -> Project {
    Project::new(&[API]).home(&[("fastgate.yaml", text)])
}

#[test]
fn it_is_on_until_the_machine_turns_it_off_and_off_when_the_file_does_not_load() {
    let none = Project::new(&[API]);
    assert!(check_updates(none.home.path()), "no file");
    for (text, looks) in [
        ("", true),
        ("checks: { limit: 5m }\n", true),
        ("check-updates: true\n", true),
        ("check-updates: false\n", false),
        ("check-updates: \"no\"\n", false),
        ("check-updates: [\n", false),
    ] {
        let project = with_home(text);
        assert_eq!(check_updates(project.home.path()), looks, "{text:?}");
    }
}

#[test]
fn the_run_graph_stands_beside_the_passes_until_the_machine_says_otherwise() {
    let none = Project::new(&[API]);
    assert_eq!(run_graph(none.home.path()), RunGraph::Beside, "no file");
    for (text, graph) in [
        ("checks: { limit: 5m }\n", RunGraph::Beside),
        ("run-graph: beside\n", RunGraph::Beside),
        ("run-graph: decide\n", RunGraph::Decide),
        ("run-graph: \"off\"\n", RunGraph::Off),
        ("run-graph: off\n", RunGraph::Off),
        ("run-graph: false\n", RunGraph::Off),
        ("run-graph: [\n", RunGraph::Off),
    ] {
        let project = with_home(text);
        assert_eq!(run_graph(project.home.path()), graph, "{text:?}");
    }
}

#[test]
fn every_file_of_a_project_is_refused_them_and_told_where_they_go() {
    for line in ["check-updates: false\n", "run-graph: \"off\"\n"] {
        let key = line.split(':').next().expect("a key");
        for file in [MAIN, ".fastgate/local/fastgate.yaml"] {
            let faults = Project::new(&[API, (file, line)]).faults();
            let says = format!(
                "{file}:1: `{key}` belongs to the computer: write it in \
                 `~/.fastgate/fastgate.yaml`"
            );
            assert!(
                faults.len() == 1 && faults[0].starts_with(&says),
                "{faults:?}"
            );
        }
    }
}

/// Everything a project resolves to beside `key` itself: the values that hold, its typed config,
/// and for each check what it runs with, which is where a pass key takes its settings from.
fn resolved(loaded: &Loaded, key: &str) -> impl PartialEq + std::fmt::Debug {
    let values: Vec<_> = effective(loaded)
        .into_iter()
        .filter(|row| row.key != key)
        .map(|row| (row.key, row.value))
        .collect();
    let targets: Vec<_> = loaded
        .config
        .runs
        .keys()
        .map(|name| loaded.target_settings_report(name))
        .collect();
    let mut tree = loaded.tree.to_json();
    // A section whose one word went to the computer stands there without any.
    let sections = tree.as_object_mut().expect("the sections");
    sections.retain(|_, section| section.as_object().is_none_or(|words| !words.is_empty()));
    (
        values,
        loaded.project.clone(),
        loaded.config.clone(),
        targets,
        tree,
    )
}

#[test]
fn turning_one_off_changes_nothing_a_project_or_a_check_resolves_to() {
    // The same file twice, the key on its last line, so every other value keeps its place.
    let rest = "checks: { case-limit: 7s }\nshow-insights: false\n";
    for line in ["check-updates: false\n", "run-graph: \"off\"\n"] {
        let project = with_home(rest);
        let without = project.loaded();
        let home = project.home.path().join("fastgate.yaml");
        std::fs::write(home, format!("{rest}{line}")).expect("write");
        let off = project.loaded();
        assert_eq!(off.warnings, without.warnings);
        assert!(!off.config.show_insights, "the shared keys still arrive");
        let key = line.split(':').next().expect("a key");
        assert_eq!(resolved(&without, key), resolved(&off, key), "{line}");
    }
}

/// Only a project in the form before `.fastgate/` has them apart from its own values.
#[test]
fn the_machines_rows_show_it_and_leave_out_the_keys_that_projects_share() {
    let shown = |text: &str| {
        let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", text)]);
        let rows = global(&load_global(s.home.path()).expect("loads")).expect("rows");
        assert!(rows.iter().all(|row| row.key != "general.tier"));
        let key = "general.check-updates";
        let row = rows.into_iter().find(|row| row.key == key).expect("a row");
        (row.value, row.source.to_string())
    };
    let (value, source) = shown("");
    assert_eq!((value, &*source), (true.into(), "built-in default"));
    let (value, source) = shown("[general]\ncheck-updates = false\n");
    assert_eq!(value, false);
    assert!(source.ends_with("fastgate.toml:2:17"), "{source}");
}

#[test]
fn a_home_with_every_section_has_no_warning() {
    let text = "checks: { limit: 5m, case-limit: 20s, parallel: true, fail-fast: false }\n\
                check-updates: false\nshow-insights: false\nrun-graph: beside\n\
                reserve: { cpu: 10%, memory: 3GiB, memory-floor: 1GiB, disk-floor: 5GiB, \
                starve-after: 10m }\nram: { budget: 4GiB }\n\
                retention: { history-days: 30, cache-days: 20 }\nlog: { enabled: true }\n\
                vulnerabilities: { enabled: true, refresh-days: 2 }\n\
                resources: { container-memory: 2GiB }\n";
    let rust = "target-dir: build\nshare-builds: auto\n";
    let project = with_home(text).home(&[("languages/rust.yaml", rust)]);
    let loaded = project.loaded();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert!(!loaded.show_insights());
    let machine = load_global(project.home.path()).expect("loads");
    assert!(machine.warnings.is_empty(), "{:?}", machine.warnings);
}
