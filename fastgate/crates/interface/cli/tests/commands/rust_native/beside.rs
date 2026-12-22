//! Two Clippy units that build in different folders run at the same time.

use super::{CONFIG, LIB, fs, git, project, report_with_env};
use crate::common::{NATIVE_MEMORY, Sample};
use std::collections::{BTreeMap, BTreeSet};

/// Two workspaces, each with its Clippy unit.
fn two_workspaces(meets: usize) -> Sample {
    two_units(meets, ["", "root = \"other\""])
}

/// Two Clippy units, each with its line of `own`. Each mock Clippy waits until `meet` holds as many
/// names as `meets` says, and leaves its own there with its priority.
fn two_units(meets: usize, own: [&str; 2]) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    let (units, _) = CONFIG.split_once("[target.rust-types]").unwrap();
    let units = units
        .replace("cpu = \"2\"", "cpu = \"1\"")
        .replace("512MiB", "8GiB")
        .replace("\"src/**\"", "\"src/**\", \"other/**\"");
    let (before, clippy) = units.split_once("[target.clippy]").unwrap();
    let [first, second] = own;
    let config = format!(
        "{before}[target.clippy]\n{first}{clippy}\n[target.clippy-other]\n{second}{clippy}"
    );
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
    places(sample, memory).into_keys().collect()
}

/// [`met`], each with the folder it built in, and on the next line the cores it could use.
fn places(sample: &Sample, memory: &str) -> BTreeMap<String, String> {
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
    let args = systems.map(|system| format!("args = [\"--target={system}\"]"));
    let sample = two_units(2, [&args[0], &args[1]]);
    for system in systems {
        let library = format!(".rustup/toolchains/1.100.1-test-fixture/lib/rustlib/{system}/lib");
        fs::create_dir_all(sample.home.path().join(library)).unwrap();
    }
    let places = places(&sample, "4096");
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
    let places = places(&two_workspaces(1), "2048");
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
