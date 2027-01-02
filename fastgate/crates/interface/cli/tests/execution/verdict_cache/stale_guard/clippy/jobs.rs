//! The jobserver can lend Cargo more compilers. Build scripts that start their own
//! compilers from NUM_JOBS must still see only the funded count at launch.

use super::{clippy_workspace, common, host_rustup_home};
use fastgate_base::env::{CLIPPY_DRIVER_ENV, CLIPPY_JOBS_ENV};
use std::fs;

pub(super) fn record_jobs(sample: &common::Sample) {
    sample.write(
        "mathlib/build.rs",
        r#"fn main() {
    let jobs = std::env::var("NUM_JOBS").unwrap();
    println!("NUM_JOBS={jobs}");
    std::fs::write("../.git/num-jobs", jobs).unwrap();
    println!("cargo::rerun-if-changed=build.rs");
}
"#,
    );
    common::commit(
        sample.dir.path(),
        "report the compiler jobs of the build script",
    );
}

#[test]
fn clippy_build_scripts_see_only_the_funded_jobs() {
    // This fixture has two threads but memory for only one compiler.
    let sample = clippy_workspace(
        "pub fn value() {}\n",
        "pub fn use_it() { mathlib::value(); }\n",
    );
    record_jobs(&sample);
    let rustup = host_rustup_home();
    let env = [common::FIXED_QUEUE, ("RUSTUP_HOME", rustup.as_str())];
    let (doc, out) = sample.json_env(&["run", "--only", "lint"], &env);
    assert_eq!(common::code(&out), 0, "{doc}");
    let jobs = fs::read_to_string(sample.dir.path().join(".git/num-jobs")).unwrap();
    assert_eq!(jobs, "1", "build.rs got NUM_JOBS={jobs}: {doc}");
}

#[test]
fn clippy_keeps_the_start_count_when_the_pipe_does_not_open() {
    let sample = common::Sample::new();
    let root = sample.dir.path();
    let (driver, link) = (root.join("driver"), root.join("link"));
    fastgate_base::fs::link::symlink(&driver, &link).unwrap();
    common::write_script(
        &root.join("cargo"),
        r#"#!/bin/sh
set -eu
test "$1" = check
test -z "${CARGO_MAKEFLAGS-}"
echo "$CARGO_BUILD_JOBS"
"#,
    );
    let out = sample
        .command()
        .arg("check")
        .env(CLIPPY_DRIVER_ENV, link)
        .env("RUSTC_WORKSPACE_WRAPPER", driver)
        .env(CLIPPY_JOBS_ENV, root.join("missing"))
        .env("CARGO_BUILD_JOBS", "3")
        .env("CARGO_MAKEFLAGS", "-j --jobserver-auth=9,10")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::stderr(&out));
    assert_eq!(common::stdout(&out).trim(), "3");
}
