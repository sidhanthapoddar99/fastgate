//! A verdict decision parses the config again only when a file the load consulted changed, and it
//! still refuses every change a fresh load would see: an included file, a new local file, a new
//! include match and a changed variable.

use super::config_unchanged;
use super::permit::reads_external;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, OPTIONS, load};
use std::{cell::Cell, fs, path::Path};

thread_local! {
    /// How many times this thread parsed the config again to compare it.
    pub(super) static RELOADS: Cell<usize> = const { Cell::new(0) };
}

const FILE: &str = ".fastgate/boundaries/suite.toml";
const BOUNDARY: &str = "paths = ['**']\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";
const INCLUDED: &str = "[test]\nbudget = \"40s\"\n";

/// Only verdict fixtures need a real commit. Pure config comparisons use a directory marker.
pub(super) fn committed_checkout(root: &Path) {
    for args in [
        &["init", "-q"][..],
        &["add", "--", "."],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

struct Project {
    dir: tempfile::TempDir,
    options: LoadOptions,
    loaded: Loaded,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // A `.git` folder bounds the walk up to the project file.
        fs::create_dir(dir.path().join(".git")).unwrap();
        write(
            dir.path(),
            "fastgate.toml",
            "[general]\ninclude = [\"parts/*.toml\"]\n",
        );
        write(dir.path(), FILE, BOUNDARY);
        write(dir.path(), "parts/a.toml", INCLUDED);
        let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
        let loaded = load(&options).unwrap();
        Self {
            dir,
            options,
            loaded,
        }
    }

    fn write(&self, name: &str, text: &str) {
        write(self.dir.path(), name, text);
    }

    /// Whether the config still matches, and whether it was parsed again to tell.
    fn check(&self, options: &LoadOptions) -> (bool, bool) {
        let before = RELOADS.with(Cell::get);
        let same = config_unchanged(&self.loaded, options);
        (same, RELOADS.with(Cell::get) > before)
    }
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn an_unchanged_config_is_not_parsed_again() {
    let project = Project::new();
    for _ in 0..3 {
        assert_eq!(project.check(&project.options), (true, false));
    }
}

#[test]
fn an_edit_that_changes_nothing_still_matches_after_a_fresh_load() {
    let project = Project::new();
    project.write(FILE, &format!("{BOUNDARY}# a note\n"));
    assert_eq!(project.check(&project.options), (true, true));
}

#[test]
fn an_edited_include_or_boundary_does_not_match() {
    for (file, text) in [
        ("parts/a.toml", INCLUDED.replace("40s", "50s")),
        (FILE, BOUNDARY.replace("true", "false")),
        (".fastgate/.fastignore", "*.tmp\n".into()),
    ] {
        let project = Project::new();
        project.write(file, &text);
        assert_eq!(project.check(&project.options), (false, true), "{file}");
    }
}

#[test]
fn a_new_local_file_does_not_match() {
    let project = Project::new();
    project.write("fastgate.local.toml", "[target.t]\ncommand = [\"false\"]\n");
    assert_eq!(project.check(&project.options), (false, true));
}

#[test]
fn a_new_include_match_or_boundary_does_not_match() {
    for (file, text) in [
        ("parts/b.toml", "[test]\nthreads = 3\n"),
        (".fastgate/boundaries/more.toml", "paths = ['more/**']\n"),
    ] {
        let project = Project::new();
        project.write(file, text);
        assert_eq!(project.check(&project.options), (false, true), "{file}");
    }
}

#[test]
fn a_changed_variable_does_not_match() {
    let project = Project::new();
    let mut options = project.options.clone();
    options.env.insert(OPTIONS[1].env.into(), "77s".into());
    assert_eq!(project.check(&options), (false, true));
}

#[test]
fn a_checkout_boundary_that_appears_below_the_project_does_not_match() {
    let project = Project::new();
    let sub = project.dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    let options = LoadOptions::files_only(Find::Upward(sub.clone()));
    let loaded = load(&options).unwrap();
    assert!(config_unchanged(&loaded, &options));
    // A nested checkout ends the walk at `sub`, so a fresh load finds no project file.
    fs::create_dir(sub.join(".git")).unwrap();
    let before = RELOADS.with(Cell::get);
    assert!(!config_unchanged(&loaded, &options));
    assert!(RELOADS.with(Cell::get) > before);
}

#[test]
fn an_external_tree_of_a_parts_target_stops_reuse_for_its_parts() {
    let dir = tempfile::tempdir().unwrap();
    for folder in [".git", "models"] {
        fs::create_dir(dir.path().join(folder)).unwrap();
    }
    let rust = |name| {
        format!(
            "[target.{name}]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"{name}\"]\nselection = \"opt-in\"\n"
        )
    };
    let text = format!(
        "[boundary.suite]\npaths = ['**']\n{}{}[target.all]\nboundary = 'suite'\nrunner = \"parts\"\nparts = [\"a\"]\n\
         [external.m]\nroot = \"models\"\ntargets = [\"all\"]\n",
        rust("a"),
        rust("b")
    );
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        &text,
    )
    .unwrap();
    let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
    let config = load(&options).unwrap().config;
    assert!(reads_external(&config, "a"));
    assert!(!reads_external(&config, "b"));
}
