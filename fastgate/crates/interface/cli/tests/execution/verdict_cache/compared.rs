//! What the project's run graph would have done, laid beside what the passes did. Each case here is
//! one in which a graph that forgot something would call a red target green.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_crate, write_workspace};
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

/// A Rust boundary `name` over `paths`, with one group of tests, `unit`.
fn boundary(name: &str, paths: &str) -> (String, String) {
    let text = format!(
        "language: rust\npaths: [{paths}]\nlint: false\nformat: false\ntypecheck: false\n\
         case-limit: 30s\ntest: {{ unit: {{}} }}\n"
    );
    (format!("boundaries/{name}.yaml"), text)
}

fn sample_of(boundaries: &[(String, String)]) -> Sample {
    let files = boundaries.iter();
    let files = files.map(|(file, text)| (file.as_str(), text.as_str()));
    let sample = Sample::with_config(&files.collect::<Vec<_>>());
    sample.write(".gitignore", "target\n");
    sample
}

/// The normal output says nothing of the graph, because it decides nothing.
#[test]
fn a_run_counts_what_the_graph_would_have_done_and_why_tells_it_of_one_check() {
    // Two projects of one boundary, so its group has a part for each.
    let project = sample_of(&[boundary("all", "a/**, b/**")]);
    let root = project.dir.path();
    for name in ["a", "b"] {
        write_crate(root, name, "[workspace]\n", "#[test]\nfn green() {}\n");
        generate_lockfile(&root.join(name));
    }
    commit(root, "two projects");
    let both = ["all.unit-a", "all.unit-b"];
    let (_, first) = run_targets(&project, &[], &both, &[]);
    assert_eq!(counts(&first), json!({"both_run": 2}), "{first}");
    let (_, again) = run_targets(&project, &[], &both, &[]);
    assert_eq!(counts(&again), json!({"both_reuse": 2}), "{again}");
    let (_, parts) = run_targets(&project, &[], &["all.unit"], &[]);
    assert_eq!(counts(&parts), json!({"both_reuse": 2}), "{parts}");

    let output = |words: &[&str]| {
        let out = project.kept_command().args(words).output();
        stdout(&out.expect("the binary runs"))
    };
    let why = output(&["why", both[0]]);
    let decided = target(&again, both[0])["cache"]["graph"]["decided"] == json!(true);
    let line = if decided {
        "run graph: reused the result of run "
    } else {
        "run graph: it would have reused the result of run "
    };
    assert!(why.contains(line), "{why}");
    let normal = output(&["run", both[0], both[1]]);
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
    // What each check took is known, and not what each part of one took.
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

/// `alpha` is green only beside `beta`, which turns a feature on for both. Only the build folder
/// says which of the two builds a run of `alpha` takes, and it is empty.
#[test]
fn a_green_of_a_group_build_would_not_answer_where_only_the_build_folder_could_tell() {
    let (project, report) = group_and_alone();
    let (result, why) = graph(&report, BOTH[0]);
    assert_eq!(result, "both_run", "{report}");
    let other = "its result is of another build of the tests";
    assert_eq!(why, other, "{report}");
    let (exit, fresh) = run_targets(&project, &["--no-cache"], &BOTH[..1], &[]);
    assert_eq!(exit, 1, "{fresh}");
    assert_eq!(target(&fresh, BOTH[0])["rust_build"], "alone", "{fresh}");
}

/// The checks of `alpha` and `beta`.
pub(super) const BOTH: [&str; 2] = ["alpha.unit", "beta.unit"];

/// Runs `alpha` with its group, empties the build folder and gives the report of a run of `alpha`
/// without the others.
#[track_caller]
fn group_and_alone() -> (Sample, Value) {
    let project = group_project();
    group_ran(&project);
    let (_, both) = run_targets(&project, &[], &BOTH, &[]);
    assert_eq!(counts(&both), json!({"both_reuse": 2}), "{both}");
    fs::remove_dir_all(project.dir.path().join("target")).expect("the build's products");
    let (_, asked) = run_targets(&project, &[], &BOTH[..1], &[]);
    (project, asked)
}

/// A project whose test of `alpha` passes only with a feature that its group has.
pub(super) fn group_project() -> Sample {
    let dep = ("boundaries/dep.yaml".into(), "paths: [dep/**]\n".into());
    let uses = |name: &str| {
        let (file, text) = boundary(name, &format!("{name}/**"));
        (file, format!("{text}uses: [dep]\n"))
    };
    let project = sample_of(&[uses("alpha"), uses("beta"), dep]);
    let root = project.dir.path();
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

    project
}

/// Runs `alpha` with its group in a [`group_project`].
#[track_caller]
pub(super) fn group_ran(project: &Sample) {
    let (exit, group) = run_targets(project, &[], &BOTH, &[]);
    assert_eq!(exit, 0, "{group}");
    assert_eq!(target(&group, BOTH[0])["rust_build"], "group", "{group}");
}

/// The build takes the first header that it finds. The one that it did not find before is on no
/// list of what it read, and neither is the test that comes with it.
#[test]
fn a_header_that_comes_earlier_in_the_search_and_its_new_test_are_seen() {
    let project = sample_of(&[boundary("app", "'**'")]);
    let root = project.dir.path();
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
    let app = "app.unit";
    let (exit, first) = run_targets(&project, &[], &[app], &[]);
    assert_eq!(exit, 0, "{first}");
    let (_, again) = run_targets(&project, &[], &[app], &[]);
    assert_eq!(graph(&again, app), ("both_reuse", ""), "{again}");

    project.write("first/flags.h", "#define EXTRA\n");
    let (exit, new) = run_targets(&project, &[], &[app], &[]);
    assert_eq!(exit, 1, "{new}");
    let failed = new["failures"][0].to_string();
    assert!(failed.contains("new"), "{new}");
    let none = "it holds no result of this work";
    assert_eq!(graph(&new, app), ("both_run", none), "{new}");
}
