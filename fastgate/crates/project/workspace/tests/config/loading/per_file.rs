//! `each`: a command of the project's own that runs once for each file.

use crate::config::form::Project;
use fastgate_workspace::config::RunKind;

const API: &str = ".fastgate/boundaries/api.yaml";

fn project(each: &str, run: &str) -> Project {
    let api = format!(
        "paths: ['**']\ncustom:\n  unit:\n    type: test\n    each: {each}\n    run: {run}\n"
    );
    Project::new(&[(API, &api)])
}

#[test]
fn a_command_for_each_file_names_its_files_and_limits_each() {
    let loaded = project("['tests/**/*.test.ts']", "[bun, test, '{file}']").loaded();
    let run = &loaded.config.runs["api.unit"];
    assert!(run.kind.parallel(), "its files run side by side");
    assert!(run.budget.is_some());
    let RunKind::PerFile(def) = &run.kind else {
        panic!("expected a command for each file");
    };
    assert_eq!(def.argv, ["bun", "test", "{file}"]);
    let matcher = def.matcher().expect("checked globs");
    assert!(matcher.is_match("tests/unit/editor.test.ts"));
    assert!(!matcher.is_match("other/unit/editor.test.ts"));
}

#[test]
fn a_command_for_each_file_needs_a_file_argument_and_project_globs() {
    let word = "give it `{file}` as a word of its own";
    for (each, run, line, says) in [
        ("['tests/**']", "[bun, test]", 6, word),
        ("['tests/**']", "['{file}']", 6, word),
        ("['tests/**']", "[bun, 'test={file}']", 6, word),
        (
            "[]",
            "[bun, test, '{file}']",
            6,
            "nothing gives `{file}` a value",
        ),
        ("['../**']", "[bun, test, '{file}']", 5, "`..`"),
    ] {
        let faults = project(each, run).faults();
        let place = format!("{API}:{line}: ");
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place) && faults[0].contains(says),
            "{each} {run}: {faults:?}"
        );
    }
}
