//! The checkout is still an ordinary Cargo target directory for other callers.

use super::{command, finish, with_a_feature, with_extra};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn linked(root: &Path, package: &str, library: bool) -> PathBuf {
    let dir = root.join("target/debug/build").join(package);
    let files = fs::read_dir(dir)
        .unwrap()
        .flat_map(|unit| fs::read_dir(unit.unwrap().path().join("out")).unwrap());
    files
        .map(|entry| entry.unwrap().path())
        .find(|file| file.is_symlink() && file.extension().is_some_and(|e| e == "rlib") == library)
        .unwrap_or_else(|| panic!("no linked output for {package}"))
}

#[test]
fn tools_can_copy_both_outputs_and_plain_cargo_rebuilds_after_memory_loss() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let root = sample.dir.path();
    super::write(
        root,
        ".fastgate/languages/rust.yaml",
        "ram-test-programs: true\n",
    );
    with_extra(&sample, "3");
    let (doc, exit) = finish(command(&sample, None, &["run", "rust.alpha"]));
    assert_eq!(exit, 0, "{doc:#}");
    assert!(
        doc["ram_cache"]["rust"]["output_admitted_bytes"].as_u64() > Some(0),
        "{doc:#}"
    );
    let library = linked(root, "dep", true);
    let harness = linked(root, "alpha", false);
    for file in [&library, &harness] {
        let copy = root.join(file.file_name().unwrap());
        assert!(fs::copy(file, &copy).unwrap() > 0);
        assert!(!copy.is_symlink());
        assert_eq!(fs::read(file).unwrap(), fs::read(&copy).unwrap());
    }
    let out = Command::new(root.join(harness.file_name().unwrap()))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    fs::remove_dir_all(sample.runtime().join("fastgate/queue/v5/ram-builds-v3")).unwrap();
    assert!(!library.exists() && !harness.exists());
    let result = Command::new("cargo")
        .current_dir(root)
        .env_remove("CI")
        .env("CARGO_PROFILE_TEST_DEBUG", "0")
        .args(["test", "--offline", "-p", "alpha", "--target-dir", "target"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        library.is_file() && harness.is_file(),
        "{library:?} {harness:?} {result:?}"
    );
    assert!(!library.is_symlink() && !harness.is_symlink());
}

#[test]
fn clearing_idle_ram_preserves_the_current_generation_for_other_tools() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let root = sample.dir.path();
    super::write(
        root,
        ".fastgate/languages/rust.yaml",
        "ram-test-programs: true\n",
    );
    for edit in ["3", "4"] {
        with_extra(&sample, edit);
        let (doc, exit) = finish(command(&sample, None, &["run", "rust.alpha"]));
        assert_eq!(exit, 0, "{doc:#}");
    }
    let files = [linked(root, "dep", true), linked(root, "alpha", false)];
    let contents = files.each_ref().map(|f| fs::read(f).unwrap());
    let times = files
        .each_ref()
        .map(|f| f.metadata().unwrap().modified().unwrap());
    let mut clear = sample.kept_command();
    clear.args(["cache", "clear-ram", "--json"]);
    let (doc, exit) = finish(clear);
    assert_eq!(exit, 0, "{doc:#}");
    assert!(doc["freed_bytes"].as_u64() > Some(0), "{doc:#}");
    for (i, file) in files.iter().enumerate() {
        assert!(!file.is_symlink());
        assert_eq!(fs::read(file).unwrap(), contents[i]);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), times[i]);
    }
}

#[test]
fn the_default_harness_still_finds_its_neighbour_through_current_exe() {
    let Some((sample, folder)) = super::with_own_folder() else {
        return;
    };
    let units = folder.join("debug/build/beta");
    for unit in fs::read_dir(units).unwrap() {
        fs::write(unit.unwrap().path().join("out/flag.txt"), "expected").unwrap();
    }
    let test = r#"
        #[test] fn reads_neighbour() {
            let me = std::env::current_exe().unwrap();
            assert_eq!(std::fs::read_to_string(me.with_file_name("flag.txt")).unwrap(), "expected");
        }
    "#;
    assert_eq!(super::edited(&sample, test, 0), "ram");
}

#[test]
fn removing_the_opt_in_restores_even_a_fresh_test_program() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let root = sample.dir.path();
    let settings = ".fastgate/languages/rust.yaml";
    super::write(root, settings, "ram-test-programs: true\n");
    with_extra(&sample, "3");
    let run = || finish(command(&sample, None, &["run", "rust.alpha"]));
    let (doc, exit) = run();
    assert_eq!(exit, 0, "{doc:#}");
    let program = linked(root, "alpha", false);
    super::write(root, settings, "ram-test-programs: false\n");
    let (doc, exit) = run();
    assert_eq!(exit, 0, "{doc:#}");
    assert!(program.is_file() && !program.is_symlink());
}

#[test]
fn zero_budget_releases_only_that_homes_builds_on_the_shared_queue() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let Some(other) = with_a_feature() else {
        return;
    };
    let run = |project| {
        let mut cmd = command(project, None, &["run", "rust.alpha"]);
        cmd.env("FASTGATE_PRIVATE_QUEUE", sample.runtime());
        let (doc, exit) = finish(cmd);
        assert_eq!(exit, 0, "{doc:#}");
    };
    for project in [&sample, &other] {
        with_extra(project, "3");
        run(project);
    }
    let own = linked(sample.dir.path(), "dep", true);
    let peer = linked(other.dir.path(), "dep", true);
    let bytes = fs::read(&own).unwrap();
    let target = fs::read_link(&own).unwrap();
    super::home(
        &sample,
        &format!("{}ram: {{ budget: 0GiB }}\n", super::RESERVE),
    );
    run(&sample);
    assert!(peer.is_symlink() && peer.is_file());
    assert!(!own.is_symlink() && !target.exists());
    assert_eq!(fs::read(&own).unwrap(), bytes);
}
