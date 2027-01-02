//! A group over several crates runs one part for each, and a part runs by name alone. So what a
//! part's pass counts that Git never lists selects the group.

use super::super::whole::{CHECK, Project};
use crate::common::{commit, document, fixture};
use serde_json::Value;

const OPENED: &str = "data/dist/opened.json";
/// The part of the crate `one`, whose test opens an ignored file that nothing names.
const PART: &str = "app.unit-one";
const IDLE: &str = "idle.unit";

const APP: &str = "\
language: rust
paths: [one/**, two/**, data/**]
lint: false
format: false
typecheck: false
test:
  unit:
    programs: [lib]
    case-limit: 60s
";

const READER: &str = r#"#[test]
fn opens() {
    use std::io::Write;
    let log = std::fs::OpenOptions::new().create(true).append(true).open("GIT/ran");
    log.unwrap().write_all(b"run\n").unwrap();
    assert!(!std::fs::read("../data/dist/opened.json").unwrap().is_empty());
}
"#;

/// The group `app.unit` over the crates `one` and `two`, with the boundary `app`, and a check of
/// another boundary. All of the group passed once.
fn parts(app: &str) -> Project {
    let idle = "paths: [idle/**]\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
    let project =
        Project::custom_with(&[("boundaries/app.yaml", app), ("boundaries/idle.yaml", idle)]);
    // The group would take the package of the main folder as a third part.
    for path in ["Cargo.toml", "Cargo.lock", "src/lib.rs"] {
        std::fs::remove_file(project.root().join(path)).expect("removed");
    }
    project.write(".gitignore", "target\n/data/dist/\n");
    project.write(OPENED, "A");
    for (name, source) in [("one", READER), ("two", "#[test]\nfn runs() {}\n")] {
        let manifest = format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n");
        project.write(&format!("{name}/Cargo.toml"), &manifest);
        project.write(&format!("{name}/src/lib.rs"), source);
        fixture::lock(&project.root().join(name), name);
    }
    commit(project.root(), "a part whose test opens an ignored file");
    let (report, exit) = ask(&project, &["run", "--json", CHECK]);
    assert_eq!((exit, project.ran()), (0, 1), "the first run: {report}");
    project
}

fn ask(project: &Project, args: &[&str]) -> (Value, i32) {
    let out = project.sample.kept_command().args(args).output();
    document(&out.expect("the binary runs"))
}

/// The targets that `plan` runs for what changed, each with the kinds of its reasons.
fn planned(project: &Project) -> Vec<(String, Vec<String>)> {
    let (plan, _) = ask(project, &["plan", "--json", "--changed", "HEAD"]);
    let targets = plan["targets"].as_array().into_iter().flatten();
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    targets
        .map(|target| {
            let reasons = target["reasons"].as_array().into_iter().flatten();
            let kinds = reasons.map(|reason| word(&reason["kind"])).collect();
            (word(&target["name"]), kinds)
        })
        .collect()
}

/// The group alone, selected for `kind` once.
fn whole(kind: &str) -> Vec<(String, Vec<String>)> {
    vec![(CHECK.to_owned(), vec![kind.to_owned()])]
}

/// The targets that a `run` report lists.
fn ran(report: &Value) -> Vec<&str> {
    let targets = report["targets"].as_array().into_iter().flatten();
    let names = targets.filter_map(|target| target["name"].as_str());
    names.collect()
}

#[test]
fn a_parts_moved_file_selects_the_group_that_runs_the_part() {
    let project = parts(APP);
    assert!(planned(&project).is_empty(), "nothing changed");
    project.write(OPENED, "B");
    assert_eq!(planned(&project), whole("ignored-moved"));
    let (report, exit) = ask(
        &project,
        &["run", "--only", "tests", "--json", "--changed", "HEAD"],
    );
    assert_eq!((exit, ran(&report)), (0, vec![CHECK]), "{report}");
    assert!(planned(&project).is_empty(), "counted now: {report}");
}

#[test]
fn a_parts_declared_ignored_file_selects_the_group_that_runs_the_part() {
    let project = parts(&format!("{APP}    reads: ['data/dist/**']\n"));
    assert_eq!(planned(&project), whole("ignored-declared"));
}

/// A change set narrows the targets a command names. A name takes in what its parts count, and a
/// part that is named itself is asked for.
#[test]
fn a_named_target_is_selected_for_what_its_part_counts() {
    for name in [CHECK, PART] {
        let project = parts(APP);
        let args = ["run", "--json", name, "--changed", "HEAD"];
        let (report, exit) = ask(&project, &args);
        assert_eq!((exit, project.ran()), (3, 1), "nothing changed: {report}");
        project.write(OPENED, "B");
        let (report, exit) = ask(&project, &args);
        assert_eq!((exit, project.ran()), (0, 2), "{name}: {report}");
        assert_eq!(ran(&report), [name], "{report}");
    }
    let project = parts(APP);
    project.write(OPENED, "B");
    let args = ["run", "--json", IDLE, "--changed", "HEAD"];
    let (report, exit) = ask(&project, &args);
    assert_eq!((exit, project.ran()), (3, 1), "not asked for: {report}");
}
