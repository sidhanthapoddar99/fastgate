//! Two Clippy units that build in different folders run at the same time.

use super::{CONFIG, LIB, fs, git, project, report_with_env};
use crate::common::{NATIVE_MEMORY, Sample};
use std::collections::BTreeSet;

/// Two workspaces, each with its Clippy unit. Each mock Clippy waits until `meet` holds as many
/// names as `meets` says, and leaves its own there with its priority.
fn two_workspaces(meets: usize) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    let (units, _) = CONFIG.split_once("[target.rust-types]").unwrap();
    let units = units
        .replace("cpu = \"2\"", "cpu = \"1\"")
        .replace("512MiB", "8GiB")
        .replace("\"src/**\"", "\"src/**\", \"other/**\"");
    let (_, clippy) = units.split_once("[target.clippy]").unwrap();
    let config = format!("{units}\n[target.clippy-other]\nroot = \"other\"{clippy}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    fs::create_dir_all(root.join("other/src")).unwrap();
    let manifest = "[package]\nname = \"other\"\nedition = \"2024\"\n";
    fs::write(root.join("other/Cargo.toml"), manifest).unwrap();
    fs::write(root.join("other/Cargo.lock"), "version = 4\n").unwrap();
    fs::write(root.join("other/src/child.rs"), "pub fn child() {}\n").unwrap();
    for folder in ["src", "other/src"] {
        let text = format!("{LIB}// fixture-meets: {meets}\n");
        fs::write(root.join(folder).join("lib.rs"), text).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "two workspaces"]);
    sample
}

/// The names and priorities the mock Clippys left, after a whole lint with `memory` MiB.
fn met(sample: &Sample, memory: &str) -> BTreeSet<String> {
    let meet = sample.home.path().join("meet");
    fs::create_dir(&meet).unwrap();
    let env = [
        (NATIVE_MEMORY, memory),
        ("FG_FIXTURE_MEET", meet.to_str().unwrap()),
    ];
    let doc = report_with_env(sample, &["lint", "--changed", "HEAD~1"], 0, &env);
    let units = doc["units"].as_array().unwrap();
    let names: Vec<_> = units.iter().map(|unit| &unit["name"]).collect();
    assert_eq!(names, ["clippy", "clippy-other"], "the report's order");
    let names = fs::read_dir(&meet).unwrap();
    names
        .map(|name| name.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_second_workspace_is_linted_beside_the_first_at_a_lower_priority() {
    // Without a scope of its own for each tool, only one runs at a time.
    if cfg!(target_os = "linux") && crate::common::guard_off() {
        return;
    }
    let sample = two_workspaces(2);
    let met = met(&sample, "4096");
    let nice: BTreeSet<_> = met
        .iter()
        .map(|name| name.split_once(' ').unwrap().1)
        .collect();
    assert_eq!((met.len(), nice.len()), (2, 2), "{met:?}");
}

#[test]
fn memory_for_one_compiler_job_runs_one_workspace_at_a_time() {
    let sample = two_workspaces(1);
    let met = met(&sample, "2048");
    let nice: BTreeSet<_> = met
        .iter()
        .map(|name| name.split_once(' ').unwrap().1)
        .collect();
    assert_eq!((met.len(), nice.len()), (2, 1), "{met:?}");
}
