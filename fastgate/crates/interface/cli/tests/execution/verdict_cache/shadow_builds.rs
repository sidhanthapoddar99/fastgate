//! A target built with its group and built alone writes its test executable to two files, because
//! the group unifies features the target alone does not turn on. Each file is compared only with
//! its own last passing build, so switching shapes never reads as a changed executable.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, target};
use serde_json::Value;
use std::fs;

const TARGETS: &str = "
[target.alpha]
runner = 'rust'
packages = ['alpha']
budget = '30s'
cache-inputs = 'declared'
[target.beta]
runner = 'rust'
packages = ['beta']
budget = '30s'
cache-inputs = 'declared'
";

/// A committed workspace where only `beta` turns on `dep`'s `extra` feature, so `alpha`'s test
/// executable differs between its group build and its build alone.
fn workspace() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = format!("[rust]\none-target = 'alone'\n{TARGETS}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    let crates = [
        (
            "dep",
            "[features]\nextra = []\n",
            "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n",
        ),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            "#[test]\nfn alpha() { let _ = dep::extra(); }\n",
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            "#[test]\nfn beta() { assert!(dep::extra()); }\n",
        ),
    ];
    write_workspace(root, &crates);
    generate_lockfile(root);
    commit(root, "group fixture");
    sample
}

/// One shadow run of `targets`: `alpha`'s build shape and the last pass of each of its
/// executables, with their hashes.
fn alpha(project: &Sample, targets: &[&str]) -> (String, Vec<(String, String)>) {
    let (exit, report) = run_targets(project, &["--cache-shadow"], targets, &[]);
    assert_eq!(exit, 0, "{report}");
    let row = target(&report, "alpha");
    let binaries: Vec<(String, String)> = row["shadow"]["binaries"]
        .as_array()
        .unwrap_or_else(|| panic!("no shadow binaries: {report}"))
        .iter()
        .map(|binary: &Value| {
            (
                binary["last_pass"].as_str().unwrap().to_owned(),
                binary["sha256"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(!binaries.is_empty(), "{report}");
    (
        row["rust_build"].as_str().unwrap_or_default().to_owned(),
        binaries,
    )
}

fn last_passes(binaries: &[(String, String)]) -> Vec<&str> {
    binaries.iter().map(|(last, _)| last.as_str()).collect()
}

#[test]
fn a_build_alone_and_a_group_build_each_compare_with_their_own_last_pass() {
    let project = workspace();
    let both = ["alpha", "beta"];
    let (shape, first) = alpha(&project, &both);
    assert_eq!(shape, "group");
    assert!(
        last_passes(&first).iter().all(|&last| last == "none"),
        "{first:?}"
    );
    let (_, again) = alpha(&project, &both);
    assert!(
        last_passes(&again).iter().all(|&last| last == "unchanged"),
        "{again:?}"
    );

    let (shape, alone) = alpha(&project, &["alpha"]);
    assert_eq!(shape, "alone");
    assert_ne!(alone, again, "the two shapes built the same executable");
    assert!(
        last_passes(&alone).iter().all(|&last| last == "none"),
        "{alone:?}"
    );

    // Cargo left the group's file alone while the target built alone.
    let (shape, grouped) = alpha(&project, &both);
    assert_eq!(shape, "group");
    assert!(
        last_passes(&grouped)
            .iter()
            .all(|&last| last == "unchanged"),
        "{grouped:?}"
    );
    let hashes =
        |rows: &[(String, String)]| rows.iter().map(|(_, sha)| sha.clone()).collect::<Vec<_>>();
    assert_eq!(hashes(&grouped), hashes(&again));
}
