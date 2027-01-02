//! Two Clippy units that build in different folders run at the same time.

use super::{LIB, MAIN, NATIVE, NO_FORMAT, fs, git, project, report_with_env};
use crate::common::{LIGHT_JOBS, Sample};
use std::collections::{BTreeMap, BTreeSet};

/// The lints of [`two_workspaces`].
const WORKSPACES: [&str; 2] = ["app.lint", "other.lint"];

/// Two workspaces, each a boundary with its lint.
fn two_workspaces(meets: usize) -> Sample {
    let own = format!("{NATIVE}{NO_FORMAT}root: .\n");
    let other = "language: rust\nroot: other\npaths: [other/**]\ntest: false\nformat: false\n";
    let boundaries = [
        ("boundaries/app.yaml", &*own),
        ("boundaries/other.yaml", other),
    ];
    two_lints(meets, &boundaries)
}

/// These boundaries, which have two lints. Each mock Clippy waits until `meet` holds as many names
/// as `meets` says, and leaves its own there with its priority.
fn two_lints(meets: usize, boundaries: &[(&str, &str)]) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    sample.config(&[&[("fastgate.yaml", MAIN)][..], boundaries].concat());
    sample.machine("cpu=1 memory=8GiB");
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
    places(sample, memory, WORKSPACES).into_keys().collect()
}

/// [`met`] of these two lints, each with the folder it built in, and on the next line the cores it
/// could use.
fn places(sample: &Sample, memory: &str, lints: [&str; 2]) -> BTreeMap<String, String> {
    let meet = sample.home.path().join("meet");
    fs::create_dir(&meet).unwrap();
    let env = [
        (LIGHT_JOBS.0, memory),
        ("FG_FIXTURE_MEET", meet.to_str().unwrap()),
    ];
    let doc = report_with_env(
        sample,
        &["run", "--only", "lint", "--delta", "HEAD~1"],
        0,
        &env,
    );
    let units = doc["targets"].as_array().unwrap();
    let names: Vec<_> = units.iter().map(|unit| &unit["name"]).collect();
    assert_eq!(names, lints, "the report's order");
    let left = fs::read_dir(&meet).unwrap().map(Result::unwrap);
    let one = |file: fs::DirEntry| {
        let place = fs::read_to_string(file.path()).unwrap();
        (file.file_name().into_string().unwrap(), place)
    };
    left.map(one).collect()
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

/// Two systems of one workspace.
#[test]
fn two_systems_of_one_workspace_are_checked_at_the_same_time() {
    if cfg!(target_os = "linux") && crate::common::guard_off() {
        return;
    }
    let systems = ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"];
    let [own, other] = systems;
    let app = format!(
        "{NATIVE}{NO_FORMAT}typecheck: false\n\
         lint: {{ platform: {own}, also: {{ windows: {{ platform: {other} }} }} }}\n"
    );
    let sample = two_lints(2, &[("boundaries/app.yaml", &app)]);
    for system in systems {
        let library = format!(".rustup/toolchains/1.100.1-test-fixture/lib/rustlib/{system}/lib");
        fs::create_dir_all(sample.home.path().join(library)).unwrap();
    }
    let places = places(&sample, "4096", ["app.lint", "app.lint-windows"]);
    let folders: BTreeSet<_> = places
        .values()
        .map(|place| place.lines().next().unwrap().rsplit_once('/').unwrap())
        .collect();
    let names: Vec<_> = folders.iter().map(|(_, name)| *name).collect();
    assert_eq!(
        names,
        systems.map(|system| format!("for-{system}")),
        "{places:?}"
    );
    let above: BTreeSet<_> = folders.iter().map(|(above, _)| *above).collect();
    assert_eq!(
        above.len(),
        1,
        "both lie in the folder of the workspace: {places:?}"
    );
}

/// Cargo is told how many compilers to run. Bound to the first cores, two of them would share those
/// while others are idle.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "its mock reads the core mask from /proc, which only Linux has"
)]
fn clippy_may_run_on_every_core_whatever_its_number_of_jobs() {
    let own = fs::read_to_string("/proc/thread-self/status").unwrap();
    let own = own
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"));
    let places = places(&two_workspaces(1), "2048", WORKSPACES);
    let cores: BTreeSet<_> = places.values().map(|place| place.lines().nth(1)).collect();
    assert_eq!(cores, BTreeSet::from([own.map(str::trim)]), "{places:?}");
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
