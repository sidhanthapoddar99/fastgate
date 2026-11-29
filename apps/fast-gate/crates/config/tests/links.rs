//! A link that leads nowhere is an error at its place, never a missing file.
#![cfg(unix)]

mod common;

use common::*;
use fast_gate_config::{Find, LoadOptions, load};
use std::os::unix::fs::symlink;

#[test]
fn a_dangling_extra_json_or_global_config_is_an_error() {
    let s = Setup::new(&[("fast-gate.toml", TARGET)], &[]);
    symlink(
        "nowhere.json",
        s.project.path().join("fast-gate.extra.json"),
    )
    .expect("link");
    let err = s.load(&[], &[]).expect_err("dangling extra");
    assert_eq!(err[0].code.id, "FG2002");
    assert!(err[0].cause.contains("leads nowhere"), "{}", err[0].cause);
    std::fs::remove_file(s.project.path().join("fast-gate.extra.json")).expect("rm");

    symlink("nowhere.toml", s.home.path().join("config.toml")).expect("link");
    let err = s.load(&[], &[]).expect_err("dangling global");
    assert_eq!(err[0].code.id, "FG2002");
    let loc = err[0].location.as_ref().expect("placed");
    assert!(loc.file.ends_with("config.toml"), "{}", loc.file.display());
}

#[test]
fn a_dangling_project_file_stops_the_walk() {
    let dir = tempfile::tempdir().expect("temp");
    write(dir.path(), &[("fast-gate.toml", TARGET), ("sub/.keep", "")]);
    symlink("gone.toml", dir.path().join("sub/fast-gate.toml")).expect("link");
    let err = load(&LoadOptions::files_only(Find::Upward(
        dir.path().join("sub"),
    )))
    .expect_err("the parent's file must not be taken");
    assert_eq!(err[0].code.id, "FG2002");
}
