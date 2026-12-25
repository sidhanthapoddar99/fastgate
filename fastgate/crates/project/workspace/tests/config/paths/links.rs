//! A link that leads nowhere is an error at its place, never a missing file.
#![cfg(unix)]

use crate::config::common::*;
use crate::config::form::{MAIN, Project, write as write_files};
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::os::unix::fs::symlink;

const API: (&str, &str) = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");

#[test]
fn a_dangling_extra_json_is_an_error() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    symlink("nowhere.json", s.project.path().join("fastgate.extra.json")).expect("link");
    let err = s.load(&[], &[]).expect_err("dangling extra");
    assert_eq!(err[0].code.id, "FG2002");
    assert!(err[0].cause.contains("leads nowhere"), "{}", err[0].cause);
}

#[test]
fn a_dangling_file_of_the_home_is_an_error_at_its_place() {
    let project = Project::new(&[API]);
    let file = project.home.path().join("fastgate.yaml");
    symlink("nowhere.yaml", &file).expect("link");
    let faults = project.load().map(|_| ()).expect_err("dangling home file");
    assert_eq!(faults[0].code.id, "FG2002");
    let cause = &faults[0].cause;
    assert!(cause.contains("leads nowhere"), "{cause}");
    let place = faults[0].location.as_ref().expect("placed");
    assert_eq!(place.file, file);
}

#[test]
fn a_dangling_project_file_stops_the_walk() {
    let project = Project::new(&[API, ("sub/.fastgate/.keep", "")]);
    let start = project.root.path().join("sub");
    symlink("gone.yaml", start.join(MAIN)).expect("link");
    let err = load(&LoadOptions::files_only(Find::Upward(start)))
        .expect_err("the parent's file must not be taken");
    assert_eq!(err[0].code.id, "FG2002");
}

#[test]
fn an_include_glob_does_not_enter_a_linked_folder_and_says_so() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("[project]\ninclude = [\"parts/**/*.toml\"]\n{TARGET}"),
            ),
            ("parts/a.toml", "[defaults]\nbudget = \"5s\"\n"),
            ("shared/b.toml", "[defaults]\ntier = \"heavy\"\n"),
        ],
        &[],
    );
    symlink("../shared", s.project.path().join("parts/link")).expect("link");
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(
        l.config.tier,
        fastgate_workspace::select::Tier::Fast,
        "shared/b.toml is not merged"
    );
    let w: Vec<_> = l
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2025")
        .collect();
    assert_eq!(w.len(), 1, "{:?}", l.warnings);
    assert!(w[0].cause.contains("parts/link"), "{}", w[0].cause);
    let loc = w[0].location.as_ref().expect("placed at the glob");
    assert_eq!(loc.key.as_deref(), Some("general.include[0]"));

    // The same link as a fixed folder of the glob is not entered either.
    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        format!("[general]\ninclude = [\"parts/link/*.toml\"]\n{TARGET}"),
    )
    .expect("write");
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(
        l.config.tier,
        fastgate_workspace::select::Tier::Fast,
        "not merged"
    );
    let w: Vec<_> = l.warnings.iter().map(|w| w.code.id).collect();
    assert_eq!(w, ["FG2025"], "{:?}", l.warnings);
}

/// A project in `real/proj` under a fresh folder, and `link` beside `real` that leads to it. The
/// project's resolved folder is the last value.
fn linked_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("temp");
    let folder = dir.path().join("real/proj");
    write_files(&folder, &[(MAIN, ""), API, ("sub/.keep", "")]);
    symlink("real", dir.path().join("link")).expect("link");
    let resolved = std::fs::canonicalize(folder).expect("resolves");
    (dir, resolved)
}

/// The project's root has one spelling whatever path named it, because Git, the store and the
/// build tools all name the checkout by its resolved folder.
#[test]
fn a_project_named_through_a_linked_folder_has_its_resolved_root() {
    let (dir, resolved) = linked_project();
    let linked = dir.path().join("link/proj");
    for find in [
        Find::File(linked.join(MAIN)),
        Find::Upward(linked.join("sub")),
    ] {
        let loaded = load(&LoadOptions::files_only(find)).expect("loads");
        assert_eq!(loaded.root, resolved);
    }
}

#[test]
fn a_start_that_cannot_be_resolved_is_an_error_that_names_it() {
    let dir = tempfile::tempdir().expect("temp");
    let start = dir.path().join("gone");
    let err = load(&LoadOptions::files_only(Find::Upward(start.clone())))
        .expect_err("a folder that is not there has no root");
    assert_eq!(err[0].code.id, "FG2002", "{err:?}");
    assert!(err[0].cause.contains("gone"), "{}", err[0].cause);
}
