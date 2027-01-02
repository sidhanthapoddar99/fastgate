//! A group of tests over two Cargo projects runs a part for each, and each part keeps its own pass.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, assert_json_exit, commit, target};
use serde_json::Value;
use std::fs;

const APP: &str = "\
language: rust
paths: ['one/**', 'two/**']
lint: false
format: false
typecheck: false
test: { unit: {} }
";
const CHECK: &str = "app.unit";
const PROJECTS: [&str; 2] = ["one", "two"];

/// A library whose one case adds a line to a file of the project's name in `.git`, which Git never
/// lists, and fails while `fail-<name>` is there.
fn library(name: &str) -> String {
    let at =
        |file: &str| format!("concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../.git/{file}-{name}\")");
    let (ran, fail) = (at("ran"), at("fail"));
    format!(
        "#[test]\nfn works() {{\n    use std::io::Write;\n    let mut notes = std::fs::OpenOptions\
         ::new().create(true).append(true).open({ran}).unwrap();\n    \
         notes.write_all(b\"run\\n\").unwrap();\n    \
         assert!(!std::path::Path::new({fail}).exists());\n}}\n"
    )
}

/// Two Cargo packages with no workspace around them.
fn project() -> Sample {
    let sample = Sample::with_config(&[("boundaries/app.yaml", APP)]);
    let root = sample.dir.path();
    sample.write(".gitignore", "target\n");
    for name in PROJECTS {
        write_crate(root, name, "", &library(name));
        generate_lockfile(&root.join(name));
    }
    commit(root, "two projects");
    sample
}

fn run(sample: &Sample, names: &[&str]) -> Value {
    ends(sample, names, 0)
}

fn ends(sample: &Sample, args: &[&str], exit: i32) -> Value {
    let mut command = sample.kept_command();
    let out = command
        .args(["run", "--only", "tests", "--json"])
        .args(args)
        .output();
    assert_json_exit(&out.expect("the binary runs"), exit)
}

/// How often the case of each project ran.
fn ran(sample: &Sample) -> [usize; 2] {
    PROJECTS.map(|name| {
        let notes = sample.dir.path().join(".git").join(format!("ran-{name}"));
        fs::read_to_string(notes)
            .unwrap_or_default()
            .lines()
            .count()
    })
}

/// A kept pass answered for the one case of each part.
#[track_caller]
fn each_answered(report: &Value) {
    let all = target(report, CHECK);
    assert_eq!(all["reused"]["passed"], 2, "{report}");
    let parts = all["parts"].as_array().unwrap();
    assert_eq!(parts.len(), PROJECTS.len(), "{report}");
    for part in parts {
        assert_eq!(part["reused"]["passed"], 1, "{report}");
        assert_eq!(part["cases"]["passed"], 1, "{report}");
    }
}

/// Both parts count the files of the boundary, so what tells them apart is that one failed.
#[test]
fn each_part_keeps_its_own_pass() {
    let sample = project();
    let fail = sample.dir.path().join(".git/fail-two");
    fs::write(&fail, "").unwrap();
    let first = ends(&sample, &[CHECK, "--no-fail-fast"], 1);
    assert_eq!(ran(&sample), [1, 1], "{first}");
    fs::remove_file(&fail).unwrap();
    let report = run(&sample, &[CHECK]);
    assert_eq!(ran(&sample), [1, 2], "{report}");
    let mixed = target(&report, CHECK);
    assert!(mixed["reused"].is_null(), "{report}");
    assert_eq!(mixed["cases"]["passed"], 2, "{report}");
    assert_eq!(mixed["parts"][0]["reused"]["passed"], 1, "{report}");
    assert!(mixed["parts"][1]["reused"].is_null(), "{report}");
    assert_eq!(mixed["parts"][1]["cache"]["state"], "fresh", "{report}");
    if target(&first, CHECK)["cpu_ms"].is_number() {
        assert!(mixed["cpu_ms"].is_number(), "{report}");
        assert!(mixed["effective_width"].is_number(), "{report}");
        assert!(report["effective_width"].is_number(), "{report}");
    }

    let report = run(&sample, &[CHECK]);
    assert_eq!(ran(&sample), [1, 2], "{report}");
    each_answered(&report);
}

#[test]
fn a_part_named_beside_its_group_runs_once_and_keeps_its_pass() {
    let sample = project();
    for _ in 0..2 {
        let report = run(&sample, &[CHECK, "app.unit-one"]);
        assert_eq!(ran(&sample), [1, 1], "{report}");
    }
}
