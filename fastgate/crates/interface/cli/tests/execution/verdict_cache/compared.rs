//! What the project's run graph would have done, laid beside what the passes did. Each case here is
//! one in which a graph that forgot something would call a red target green.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, code, commit, stdout, target};
use serde_json::{Value, json};
use std::fs;

/// The counts of a report, without those that are zero.
fn counts(report: &Value) -> Value {
    let mut counts = report["run_graph"].clone();
    let all = counts.as_object_mut().unwrap_or_else(|| panic!("{report}"));
    all.retain(|_, count| *count != 0);
    counts
}

/// What the graph would have done with `name`, and why.
fn graph<'r>(report: &'r Value, name: &str) -> (&'r str, &'r str) {
    let graph = &target(report, name)["cache"]["graph"];
    let text = |field: &str| graph[field].as_str().unwrap_or_default();
    (text("result"), text("why"))
}

const COMMANDS: &str = "
[target.a]
runner = 'command'
command = ['true']
selection = 'opt-in'
[target.b]
runner = 'command'
command = ['true']
selection = 'opt-in'
[target.all]
runner = 'parts'
parts = ['a', 'b']
";

/// The normal output says nothing of the graph, because it decides nothing.
#[test]
fn a_run_counts_what_the_graph_would_have_done_and_why_tells_it_of_one_target() {
    let project = Sample::new();
    let root = project.dir.path();
    crate::common::write_project(root.join("fastgate.toml"), COMMANDS).unwrap();
    commit(root, "two commands");
    let (_, first) = run_targets(&project, &[], &["a", "b"], &[]);
    assert_eq!(counts(&first), json!({"both_run": 2}), "{first}");
    let (_, again) = run_targets(&project, &[], &["a", "b"], &[]);
    assert_eq!(counts(&again), json!({"both_reuse": 2}), "{again}");
    let (_, parts) = run_targets(&project, &[], &["all"], &[]);
    assert_eq!(counts(&parts), json!({"both_reuse": 2}), "{parts}");

    let output = |words: &[&str]| {
        let out = project.kept_command().args(words).output();
        stdout(&out.expect("the binary runs"))
    };
    let why = output(&["why", "a"]);
    let line = "run graph: it would have reused the result of run ";
    assert!(why.contains(line), "{why}");
    let normal = output(&["run", "a", "b"]);
    assert!(!normal.contains("graph"), "{normal}");

    let (kept, out) = project.json(&["analyze", "graph"]);
    assert_eq!(code(&out), 0, "{kept}");
    let kept = &kept["graph"];
    assert_eq!(kept["runs"], 4, "{kept}");
    let ran = &kept["results"]["both_run"];
    assert_eq!(
        (&ran["times"], &ran["time"]["recorded"]),
        (&json!(2), &json!(2))
    );
    // What each target took is known, and not what each part of one took.
    let reused = &kept["results"]["both_reuse"];
    let time = &reused["time"];
    assert_eq!(
        (&reused["times"], &time["recorded"], &time["unknown"]),
        (&json!(6), &json!(4), &json!(2)),
        "{kept}"
    );
    let compared = &kept["started"]["compared"]["times"];
    assert_eq!((compared, &kept["red"]), (&json!(2), &json!([])), "{kept}");
}

/// `alpha` is green only beside `beta`, which turns a feature on for both.
#[test]
fn a_green_of_a_group_build_would_not_answer_the_target_that_is_built_alone() {
    let (_project, report) = group_and_alone("alone");
    assert_eq!(report["exit_code"], 1, "{report}");
    // Its key names no group, so the group's result is none of its work.
    let none = "it holds no result of this work";
    assert_eq!(graph(&report, "alpha"), ("both_run", none), "{report}");
}

/// Only the build folder says which of the two builds a run of `alpha` takes, and it is empty.
#[test]
fn a_green_of_a_group_build_would_not_answer_where_only_the_build_folder_could_tell() {
    let (project, report) = group_and_alone("auto");
    let (result, why) = graph(&report, "alpha");
    assert!(
        ["both_run", "only_passes_reuse"].contains(&result),
        "{report}"
    );
    let held = "the build folder does not hold the build of its result any more";
    assert_eq!(why, held, "{report}");
    let (exit, fresh) = run_targets(&project, &["--no-cache"], &["alpha"], &[]);
    assert_eq!(exit, 1, "{fresh}");
    assert_eq!(target(&fresh, "alpha")["rust_build"], "alone", "{fresh}");
}

/// Runs `alpha` with its group, empties the build folder and gives the report of a run of `alpha`
/// without the others. `one_target` is the project's setting.
#[track_caller]
fn group_and_alone(one_target: &str) -> (Sample, Value) {
    let project = Sample::new();
    group_ran(&project, one_target);
    let (_, both) = run_targets(&project, &[], &["alpha", "beta"], &[]);
    assert_eq!(counts(&both), json!({"both_reuse": 2}), "{both}");
    fs::remove_dir_all(project.dir.path().join("target")).expect("the build's products");
    let (_, asked) = run_targets(&project, &[], &["alpha"], &[]);
    (project, asked)
}

/// Runs `alpha` with its group in `project`. Its test passes only with a feature that the group has.
#[track_caller]
pub(super) fn group_ran(project: &Sample, one_target: &str) {
    let root = project.dir.path();
    let config = format!(
        "[rust.test]\none-target = '{one_target}'\n\
         [target.alpha]\nrunner = 'rust'\npackages = ['alpha']\nbudget = '30s'\n\
         [target.beta]\nrunner = 'rust'\npackages = ['beta']\nbudget = '30s'\n"
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    let test = |name: &str| format!("#[test]\nfn {name}() {{ assert!(dep::extra()); }}\n");
    let crates = [
        ("dep", "[features]\nextra = []\n", extra),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            &test("alpha"),
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            &test("beta"),
        ),
    ];
    write_workspace(root, &crates);
    generate_lockfile(root);
    commit(root, "a feature that only the group has");

    let (exit, group) = run_targets(project, &[], &["alpha", "beta"], &[]);
    assert_eq!(exit, 0, "{group}");
    assert_eq!(target(&group, "alpha")["rust_build"], "group", "{group}");
}

/// The build takes the first header that it finds. The one that it did not find before is on no
/// list of what it read, and neither is the test that comes with it.
#[test]
fn a_header_that_comes_earlier_in_the_search_and_its_new_test_are_seen() {
    let project = Sample::new();
    let root = project.dir.path();
    let config = "[target.t]\nrunner = 'rust'\nbudget = '30s'\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    project.write(".gitignore", "/target\n");
    project.write(
        "Cargo.toml",
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\nbuild = 'build.rs'\n",
    );
    project.write("src/lib.rs", "#[test]\nfn old() {}\n");
    project.write(
        "tests/extra.rs",
        "#[cfg(extra)]\n#[test]\nfn new() { panic!(\"only with the first header\"); }\n",
    );
    project.write(
        "build.rs",
        "fn main() {
    println!(\"cargo::rustc-check-cfg=cfg(extra)\");
    let mut found = [\"first/flags.h\", \"second/flags.h\"].iter();
    let header = found.find_map(|path| std::fs::read_to_string(path).ok());
    if header.expect(\"a header\").contains(\"EXTRA\") {
        println!(\"cargo::rustc-cfg=extra\");
    }
}
",
    );
    project.write("second/flags.h", "// none\n");
    generate_lockfile(root);
    commit(root, "a build that searches for its header");
    let (exit, first) = run_targets(&project, &[], &["t"], &[]);
    assert_eq!(exit, 0, "{first}");
    let (_, again) = run_targets(&project, &[], &["t"], &[]);
    assert_eq!(graph(&again, "t"), ("both_reuse", ""), "{again}");

    project.write("first/flags.h", "#define EXTRA\n");
    let (exit, new) = run_targets(&project, &[], &["t"], &[]);
    assert_eq!(exit, 1, "{new}");
    let failed = new["failures"][0].to_string();
    assert!(failed.contains("new"), "{new}");
    let none = "it holds no result of this work";
    assert_eq!(graph(&new, "t"), ("both_run", none), "{new}");
}
