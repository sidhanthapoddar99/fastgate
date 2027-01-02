//! The lane keeps a disk seed for each checkout even when rustc writes its next session in RAM.

use super::{Lab, RUN, Report, TESTS, commit, write};
use crate::common::has_swap;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A lab where RAM builds are possible.
fn lab() -> Option<Lab> {
    if has_swap() { None } else { Lab::silent() }
}

fn budget(lab: &Lab, gib: u32) {
    lab.settings(&format!(
        "reserve: {{ disk-floor: 0KiB }}\nram: {{ budget: {gib}GiB }}\n"
    ));
}

/// Runs the tests as most people's shells do, whose new folders others may read. Cargo keeps no
/// incremental files where `CI` is set.
fn build(lab: &Lab, tree: &Path) -> Report {
    build_with(lab.command(tree, &RUN), tree)
}

fn build_with(run: Command, tree: &Path) -> Report {
    let mut shell = Command::new("sh");
    shell.args(["-c", "umask 022; exec \"$0\" \"$@\""]);
    shell.arg(run.get_program()).args(run.get_args());
    shell.current_dir(tree);
    for (name, value) in run.get_envs() {
        match value {
            Some(value) => shell.env(name, value),
            None => shell.env_remove(name),
        };
    }
    shell.env_remove("CI");
    Report::of(shell.env("FG_TEST_COLD_MEMORY_MIB", "2048"))
}

fn sessions(root: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("s-") && path.extension().is_none() {
                found.insert(path);
            } else if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            }
        }
    }
    found
}

fn disk(lab: &Lab) -> PathBuf {
    lab.lanes().join("1/build/debug/incremental")
}

fn ram(lab: &Lab, tree: &Path) -> PathBuf {
    let key = fastgate_store::ProjectId::from_git_common_dir(tree);
    lab.sample
        .runtime()
        .join("fastgate/queue/v5/ram-builds-v3")
        .join(key.folder_name())
        .join("target")
}

#[test]
fn linked_edits_use_ram_only_after_a_disk_seed_and_a_positive_budget() {
    let Some(lab) = lab() else { return };
    let a = lab.checkout("a", 2);
    budget(&lab, 0);
    build(&lab, &a).built_in(1, 0);
    let first = sessions(&disk(&lab));
    Lab::give(&a, 3, 3);
    build(&lab, &a).built_in(1, 0);
    let seed = sessions(&disk(&lab));
    assert_ne!(first, seed);
    assert!(!ram(&lab, &a).exists());
    budget(&lab, 2);
    Lab::give(&a, 4, 3);
    build(&lab, &a).went(1, "ram", "build lane 1");
    assert_eq!(sessions(&disk(&lab)), seed);
    assert!(
        sessions(&ram(&lab, &a))
            .iter()
            .any(|path| !path.is_symlink())
    );
}

/// A worktree of a project whose `languages/rust.yaml` says this.
fn worktree(lab: &Lab, rust: &str) -> PathBuf {
    lab.config(TESTS, &[("languages/rust.yaml", rust)]);
    commit(lab.first());
    budget(lab, 2);
    lab.checkout("a", 2)
}

#[test]
fn a_worktree_builds_in_the_folder_its_project_names_with_ram_and_no_lane() {
    let Some(lab) = lab() else { return };
    let a = worktree(&lab, "share-builds: true\ntarget-dir: target/own\n");
    build(&lab, &a).built_outside("names its own build folder");
    let own = a.join("target/own/debug/incremental");
    let seed = sessions(&own);
    assert!(!seed.is_empty());
    for (value, want, failed) in [(3, 3, 0), (4, 3, 1)] {
        Lab::give(&a, value, want);
        build(&lab, &a).went(failed, "ram", "");
        assert_eq!(sessions(&own), seed, "the edit went to the disk");
    }
    assert!(!lab.lanes().exists() && !a.join("target/debug").exists());
}

#[test]
fn a_profile_of_the_project_uses_ram_for_its_own_folder_of_the_lane() {
    let Some(lab) = lab() else { return };
    let root = lab.first();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let manifest = manifest + "profile.ci.inherits = 'dev'\n";
    write(root, "Cargo.toml", &manifest);
    let a = worktree(&lab, "share-builds: true\nbuild-type: ci\n");
    build(&lab, &a).built_in(1, 0);
    let own = lab.lanes().join("1/build/ci/incremental");
    let seed = sessions(&own);
    assert!(!seed.is_empty());
    for (value, want, failed) in [(3, 3, 0), (4, 3, 1)] {
        Lab::give(&a, value, want);
        build(&lab, &a).went(failed, "ram", "build lane 1");
        assert_eq!(sessions(&own), seed, "the edit went to the disk");
    }
}

#[test]
fn alternating_checkouts_seed_only_their_own_units_and_run_their_own_programs() {
    let Some(lab) = lab() else { return };
    budget(&lab, 2);
    let (a, b) = (lab.checkout("a", 2), lab.checkout("b", 3));
    build(&lab, &a).built_in(1, 0);
    let first = sessions(&disk(&lab));
    build(&lab, &b).built_in(1, 0);
    let both = sessions(&disk(&lab));
    assert!(first.is_subset(&both) && first.len() < both.len());
    for (tree, value, want) in [(&a, 4, 4), (&b, 5, 4), (&a, 6, 5), (&b, 7, 7)] {
        Lab::give(tree, value, want);
        let report = build(&lab, tree);
        report.went(i32::from(value != want), "ram", "build lane 1");
        let failed = report.target()["cases"]["failed"].as_u64();
        assert_eq!(failed > Some(0), value != want, "{report:?}");
        let saved = sessions(&ram(&lab, tree));
        assert!(!saved.is_empty());
        for session in saved {
            let unit = session.parent().unwrap().file_name().unwrap();
            let mine = first.iter().any(|s| s.parent().unwrap().ends_with(unit));
            assert_eq!(mine, tree == &a, "{session:?}");
        }
        assert_eq!(sessions(&disk(&lab)), both);
    }
}

#[test]
fn a_lane_that_was_removed_and_filled_again_gives_each_edit_its_own_result() {
    let Some(lab) = lab() else { return };
    budget(&lab, 2);
    let a = lab.checkout("a", 2);
    build(&lab, &a).built_in(1, 0);
    Lab::give(&a, 3, 3);
    build(&lab, &a).went(0, "ram", "build lane 1");
    fs::remove_dir_all(lab.lanes().join("1")).unwrap();
    Lab::give(&a, 4, 3);
    build(&lab, &a).built_in(1, 1);
    let seed = sessions(&disk(&lab));
    assert!(!seed.is_empty());
    Lab::give(&a, 5, 5);
    build(&lab, &a).went(0, "ram", "build lane 1");
    assert_eq!(sessions(&disk(&lab)), seed);
}

/// Leaves links to the lane's disk sessions in RAM: an edit that does not compile keeps them.
fn with_links(lab: &Lab) -> PathBuf {
    budget(lab, 2);
    let a = lab.checkout("a", 2);
    build(lab, &a).built_in(1, 0);
    let code = "pub const VALUE: u32 = \"\";";
    write(&a, "app/src/number.rs", code);
    let failed = build(lab, &a);
    failed.went(failed.exit.max(1), "ram", "build lane 1");
    assert!(links(lab, &a).iter().any(|link| link.exists()));
    a
}

fn links(lab: &Lab, tree: &Path) -> BTreeSet<PathBuf> {
    let mut links = sessions(&ram(lab, tree));
    links.retain(|path| path.is_symlink());
    links
}

/// That the next edits get their own code from a build in RAM.
#[track_caller]
fn goes_on(lab: &Lab, tree: &Path) {
    let links = links(lab, tree);
    assert!(!links.is_empty() && links.iter().all(|link| !link.exists()));
    for (value, want, failed) in [(6, 3, true), (7, 7, false)] {
        Lab::give(tree, value, want);
        let report = build(lab, tree);
        report.went(i32::from(failed), "ram", "build lane 1");
        let cases = report.target()["cases"]["failed"].as_u64();
        assert_eq!(cases > Some(0), failed, "{report:?}");
    }
}

#[test]
fn a_disk_build_after_an_edit_that_did_not_compile_leaves_ram_usable() {
    let Some(lab) = lab() else { return };
    let a = with_links(&lab);
    // An explicit zero clears this home's idle builds, including the links
    // this test needs. An unset budget runs on disk without clearing them.
    lab.settings("reserve: { disk-floor: 0KiB }\n");
    Lab::give(&a, 4, 4);
    build(&lab, &a).built_in(1, 0);
    budget(&lab, 2);
    goes_on(&lab, &a);
}

#[test]
fn a_lane_cleaned_under_its_ram_links_gives_a_normal_compile() {
    let Some(lab) = lab() else { return };
    let a = with_links(&lab);
    let units: BTreeSet<_> = sessions(&disk(&lab))
        .iter()
        .map(|session| session.parent().unwrap().to_owned())
        .collect();
    // The cleanup removes whole units and leaves their folder.
    let other = disk(&lab).join("kept-0");
    fs::create_dir(other).unwrap();
    for unit in units {
        fs::remove_dir_all(unit).unwrap();
    }
    goes_on(&lab, &a);
}

#[test]
fn pressure_saves_the_current_session_before_a_worktree_returns() {
    let Some(lab) = lab() else { return };
    let a = lab.checkout("a", 2);
    let b = lab.checkout("b", 3);
    budget(&lab, 2);
    build(&lab, &a).built_in(1, 0);
    build(&lab, &b).built_in(1, 0);
    Lab::give(&a, 6, 6);
    // This tiny package needs a lower threshold to exercise a real save.
    let mut cmd = lab.command(&a, &RUN);
    cmd.env("FG_TEST_RAM_SECONDS", "0");
    build_with(cmd, &a).went(0, "ram", "build lane 1");
    let root = ram(&lab, &a);
    let newest = sessions(&root)
        .into_iter()
        .filter(|s| !s.is_symlink())
        .collect::<Vec<_>>();
    assert!(!newest.is_empty());
    let bytes = fastgate_base::fs::size::allocated(&root).unwrap();
    let kib = bytes.div_ceil(1024) + 96;
    lab.settings(&format!(
        "reserve: {{ disk-floor: 0KiB }}\nram: {{ budget: {kib}KiB }}\n"
    ));
    Lab::give(&b, 5, 5);
    let report = build(&lab, &b);
    assert_eq!(report.exit, 0, "{report:?}");
    assert!(
        report.doc["ram_cache"]["rust"]["save_bytes"].as_u64() > Some(0),
        "{report:?}"
    );
    for path in &newest {
        let unit = path.parent().unwrap().file_name().unwrap();
        let saved = disk(&lab).join(unit).join(path.file_name().unwrap());
        assert!(saved.is_dir(), "lost {}: {report:?}", saved.display());
        assert!(!path.exists(), "session never left RAM");
    }
    budget(&lab, 2);
    Lab::give(&a, 7, 6);
    build(&lab, &a).went(1, "ram", "build lane 1");
}

fn measure_notes(lab: &Lab, tree: &Path) {
    build(lab, tree).built_in(1, 0);
    Lab::give(tree, 3, 3);
    let first = build(lab, tree);
    first.went(0, "ram", "build lane 1");
    assert_eq!(first.doc["ram_cache"]["rust"]["output_admitted_bytes"], 0);
}

#[test]
fn a_unit_link_survives_handoff_and_a_red_test_stays_red() {
    let Some(lab) = lab() else { return };
    budget(&lab, 2);
    let a = lab.checkout("a", 2);
    let b = lab.checkout("b", 3);
    measure_notes(&lab, &a);
    Lab::give(&a, 4, 5);
    let report = build(&lab, &a);
    report.went(1, "ram", "build lane 1");
    let package = disk(&lab).parent().unwrap().join("build/app");
    let links: Vec<_> = fs::read_dir(&package)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_symlink())
        .collect();
    assert!(!package.is_symlink() && !links.is_empty(), "{report:?}");
    assert!(links.iter().all(|link| link.join("fingerprint").is_dir()));
    build(&lab, &b).built_in(1, 0);
    assert!(links.iter().all(|link| link.is_symlink() && link.is_dir()));
    build(&lab, &a).went(1, "ram", "build lane 1");
    Lab::give(&a, 5, 5);
    build(&lab, &a).went(0, "ram", "build lane 1");
}

#[test]
fn a_restart_without_the_ram_disk_rebuilds_the_missing_units() {
    let Some(lab) = lab() else { return };
    budget(&lab, 2);
    let tree = lab.checkout("a", 2);
    measure_notes(&lab, &tree);
    Lab::give(&tree, 4, 4);
    build(&lab, &tree).went(0, "ram", "build lane 1");
    let package = disk(&lab).parent().unwrap().join("build/app");
    let linked = || {
        fs::read_dir(&package)
            .unwrap()
            .flatten()
            .any(|e| e.path().is_symlink())
    };
    assert!(linked());
    let root = ram(&lab, &tree);
    fs::remove_dir_all(root.parent().unwrap()).unwrap();
    budget(&lab, 0);
    Lab::give(&tree, 7, 4);
    build(&lab, &tree).built_in(1, 1);
    assert!(!linked());
}

#[test]
fn private_trial_keeps_outputs_on_disk_and_times_each_rustc() {
    let Some(lab) = lab() else { return };
    budget(&lab, 2);
    let tree = lab.checkout("a", 2);
    measure_notes(&lab, &tree);
    Lab::give(&tree, 4, 4);
    let mut cmd = lab.command(&tree, &RUN);
    cmd.env("FG_TEST_RAM_SECONDS", "20")
        .env("FG_TEST_RAM_OUTPUTS", "never");
    let report = build_with(cmd, &tree);
    report.went(0, "ram", "build lane 1");
    assert_eq!(report.doc["ram_cache"]["rust"]["output_admitted_bytes"], 0);
    assert_eq!(report.doc["ram_cache"]["rust"]["output_spilled_bytes"], 0);
    let path = ram(&lab, &tree).parent().unwrap().join("owner-v3.json");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let pool = &record["packages"];
    assert_eq!(pool["trial"]["minimum_us"], 20_000_000);
    let units = pool["slots"].as_object().unwrap();
    assert!(!units.is_empty());
    assert!(
        units
            .values()
            .all(|s| s["output"] == false && s["work_us"].as_u64() > Some(0))
    );
}
