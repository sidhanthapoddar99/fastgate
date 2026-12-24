//! A config with the old thread numbers: it runs as before and says once what became of them, and
//! `config migrate` takes them out.

use super::{Project, stderr};
use crate::common;
use serde_json::Value;

const MAIN: &str = "[general]\nid = \"numbers\"\n\n\
    [gate]\nwithout = [\"lint\", \"typecheck\"]\n\n[test]\nthreads = 4\n\n[lint]\nthreads = 2\n";
const AREA: &str = "paths = [\"area/**\"]\n\n\
    [target.wide]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"test $FASTGATE_LEASE_THREADS -ge 2\"]\n\
    cache-inputs = \"declared\"\nthreads = 8\n\n\
    [target.lone]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"test $FASTGATE_LEASE_THREADS = 1\"]\n\
    cache-inputs = \"declared\"\nthreads = 1\n";
/// Its service may have room for eight workers only.
const SUITE: &str = "paths = [\"suite/**\"]\n\n[target.suite]\nrunner = \"pytest\"\nthreads = 8\n";

fn project() -> Project {
    let area = ".fastgate/boundaries/area.toml";
    let project = Project::new(&[("fastgate.toml", MAIN), (area, AREA), ("area/a.txt", "a")]);
    common::commit(project.dir.path(), "a config with numbers");
    project
}

/// How many diagnostics of `doc` are about an old key.
fn old_keys(doc: &Value) -> usize {
    let found = doc["diagnostics"].as_array().expect("diagnostics");
    let old = |fault: &&Value| fault["code"] == "FG2033";
    found.iter().filter(old).count()
}

#[test]
fn a_run_and_a_gate_with_old_numbers_pass_and_say_so_once() {
    let project = project();
    let (doc, out) = project.json(
        &["run", "wide", "lone", "--json", "--set", "reserve.cpu=0"],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(old_keys(&doc), 1, "{doc}");
    common::write(project.dir.path(), "area/a.txt", "b");
    let said = project.run(&["gate", "--set", "reserve.cpu=0"], &[]);
    assert_eq!(said.status.code(), Some(0), "{}", stderr(&said));
    let said = format!("{}{}", String::from_utf8_lossy(&said.stdout), stderr(&said));
    assert_eq!(said.matches("FG2033").count(), 1, "{said}");
    assert!(said.contains("in 4 places"), "{said}");
    assert!(said.contains("fastgate config migrate"), "{said}");
}

#[test]
fn a_migration_names_the_suites_that_lose_a_limit() {
    let suite = ".fastgate/boundaries/suite.toml";
    let project = Project::new(&[
        ("fastgate.toml", MAIN),
        (suite, SUITE),
        ("suite/a.txt", "a"),
    ]);
    let said = |args: &[&str]| String::from_utf8(project.run(args, &[]).stdout).expect("text");
    let note =
        "note: a limit above one thread goes from `suite`. If a service that such a suite starts";
    let shown = said(&["config", "migrate", "--dry-run"]);
    assert_eq!(shown.matches(note).count(), 1, "{shown}");
    let (doc, _) = project.json(&["config", "migrate", "--json"], &[]);
    assert_eq!(
        doc["unbounded_targets"],
        serde_json::json!(["suite"]),
        "{doc}"
    );
    let after = said(&["config", "migrate"]);
    assert!(!after.contains("note:"), "{after}");
}

#[test]
fn a_migration_takes_the_numbers_out_and_the_warning_goes() {
    let project = project();
    let run = ["run", "wide", "lone", "--json", "--set", "reserve.cpu=0"];
    let (doc, out) = project.json(&run, &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let checked = project.run(&["config", "migrate", "--check"], &[]);
    assert_eq!(checked.status.code(), Some(1), "{}", stderr(&checked));
    let changed = project.run(&["config", "migrate"], &[]);
    assert_eq!(changed.status.code(), Some(0), "{}", stderr(&changed));

    let read = |file| std::fs::read_to_string(project.dir.path().join(file)).expect("read");
    let area = read(".fastgate/boundaries/area.toml");
    // The second command names the variable, so the word that keeps it at one thread stays.
    let words = AREA
        .replace("threads = 8", "parallel = true")
        .replace("threads = 1", "parallel = false");
    assert_eq!(area, words);
    let main = read("fastgate.toml");
    assert!(
        !main.contains("threads") && !main.contains("[lint]"),
        "{main}"
    );
    assert!(
        main.contains("min-version"),
        "an older fastgate cannot read the word: {main}"
    );

    let (doc, out) = project.json(&run, &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(old_keys(&doc), 0, "{doc}");
}
