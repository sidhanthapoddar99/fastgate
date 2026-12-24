//! A config with the old `[share]`: it holds a run back no more, says so once, and `config migrate`
//! takes it out.

use super::{Project, stderr};
use crate::common;
use serde_json::Value;

const MAIN: &str = "[general]\nid = \"shares\"\n\n[share]\ncpu = \"1\"\nmemory = \"64MiB\"\n\n\
    [gate]\nwithout = [\"lint\", \"typecheck\"]\n";
const LOCAL: &str = "[share]\ncpu = \"1\"\n";
/// It passes on two threads or more, which the share would not give it.
const AREA: &str = "paths = [\"area/**\"]\n\n\
    [target.wide]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"test $FASTGATE_LEASE_THREADS -ge 2\"]\n\
    cache-inputs = \"declared\"\n";

fn project() -> Project {
    let project = Project::new(&[
        ("fastgate.toml", MAIN),
        (".fastgate/boundaries/area.toml", AREA),
        ("area/a.txt", "a"),
    ]);
    common::commit(project.dir.path(), "a config with a share");
    common::write(project.dir.path(), "fastgate.local.toml", LOCAL);
    project
}

#[test]
fn a_run_and_a_gate_with_an_old_share_take_what_the_machine_has() {
    let project = project();
    let fixed = [common::FIXED_QUEUE];
    let (doc, out) = project.json(&["run", "wide", "--json"], &fixed);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["admission"]["threads"], 12, "{doc}");
    common::write(project.dir.path(), "area/a.txt", "b");
    let said = project.run(&["gate"], &fixed);
    assert_eq!(said.status.code(), Some(0), "{}", stderr(&said));
    let said = format!("{}{}", String::from_utf8_lossy(&said.stdout), stderr(&said));
    assert_eq!(said.matches("FG2033").count(), 1, "{said}");
    assert!(said.contains("no longer read in 2 files"), "{said}");

    let changed = project.run(&["config", "migrate"], &[]);
    assert_eq!(changed.status.code(), Some(0), "{}", stderr(&changed));
    let read = |file| std::fs::read_to_string(project.dir.path().join(file)).expect("read");
    let left = MAIN.replace("[share]\ncpu = \"1\"\nmemory = \"64MiB\"\n\n", "");
    let main = read("fastgate.toml");
    let main: String = main
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("min-version"))
        .collect();
    assert_eq!(main, left);
    assert_eq!(read("fastgate.local.toml"), "");
    let (doc, _) = project.json(&["run", "wide", "--json"], &fixed);
    assert_eq!(doc["diagnostics"], Value::Array(Vec::new()), "{doc}");
}

/// The tests' configs name their machine in a table that is taken out before fastgate sees it. One
/// that reaches fastgate stops it, so no project can come to rely on it.
#[test]
fn the_machine_of_a_test_is_no_setting() {
    let project = Project::new(&[]);
    let file = project.dir.path().join("fastgate.toml");
    std::fs::write(file, "[machine]\ncpu = \"4\"\n").expect("write");
    let (doc, out) = project.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(2), "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG2010", "{doc}");
    let cause = doc["diagnostics"][0]["cause"].as_str().expect("cause");
    assert!(cause.contains("`machine`"), "{cause}");
}
