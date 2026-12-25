//! A config with the old thread numbers: it runs as before and says once what became of them, and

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
