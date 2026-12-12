//! A link that leads nowhere is an error at its place, never a missing file.
#![cfg(unix)]

use crate::config::common::*;
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::os::unix::fs::symlink;

#[test]
fn a_dangling_extra_json_or_global_config_is_an_error() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    symlink("nowhere.json", s.project.path().join("fastgate.extra.json")).expect("link");
    let err = s.load(&[], &[]).expect_err("dangling extra");
    assert_eq!(err[0].code.id, "FG2002");
    assert!(err[0].cause.contains("leads nowhere"), "{}", err[0].cause);
    std::fs::remove_file(s.project.path().join("fastgate.extra.json")).expect("rm");

    symlink("nowhere.toml", s.home.path().join("fastgate.toml")).expect("link");
    let err = s.load(&[], &[]).expect_err("dangling global");
    assert_eq!(err[0].code.id, "FG2002");
    let loc = err[0].location.as_ref().expect("placed");
    assert!(
        loc.file.ends_with("fastgate.toml"),
        "{}",
        loc.file.display()
    );
}

#[test]
fn a_dangling_project_file_stops_the_walk() {
    let dir = tempfile::tempdir().expect("temp");
    write(dir.path(), &[("fastgate.toml", TARGET), ("sub/.keep", "")]);
    symlink("gone.toml", dir.path().join("sub/fastgate.toml")).expect("link");
    let err = load(&LoadOptions::files_only(Find::Upward(
        dir.path().join("sub"),
    )))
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
    std::fs::write(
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
