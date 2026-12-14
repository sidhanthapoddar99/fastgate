//! What a person or an agent reads when Cargo could not build the tests.

use super::project;
use crate::common::{self, Sample, commit, fixture};
use std::fs;

/// The plain text of a run of the whole project, and its exit code.
fn plain(sample: &Sample) -> (i32, String) {
    let home = sample.home.path().join("fastgate");
    let out = fixture::run(
        sample.dir.path(),
        &home,
        &["run", "rust"],
        &[common::LIGHT_JOBS],
    );
    (common::code(&out), common::stdout(&out))
}

#[test]
fn a_compile_error_is_in_the_plain_text_with_its_place() {
    let sample = project("pub fn a() -> u32 { \"no\" }\n#[test]\nfn t() { assert_eq!(a(), 1); }\n");
    let (code, text) = plain(&sample);
    assert_eq!(code, 1, "{text}");
    assert_eq!(
        text.matches("error[E0308]: mismatched types").count(),
        1,
        "{text}"
    );
    assert!(text.contains("src/lib.rs:1:21"), "{text}");
}

#[test]
fn a_project_without_a_lockfile_is_told_how_to_make_one() {
    let sample = project("#[test]\nfn t() {}\n");
    let root = sample.dir.path();
    fs::remove_file(root.join("Cargo.lock")).unwrap();
    commit(root, "no lockfile");
    let (code, text) = plain(&sample);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("cannot create the lock file"), "{text}");
    assert!(text.contains("next: cargo generate-lockfile"), "{text}");
    assert!(!root.join("Cargo.lock").exists(), "fastgate writes none");
}

#[test]
fn a_package_that_is_not_there_is_named_by_cargo() {
    let sample = project("#[test]\nfn t() {}\n");
    let config = sample.dir.path().join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("lib = true", "packages = ['fork-fixtur']"),
    )
    .unwrap();
    let (code, text) = plain(&sample);
    assert_eq!(code, 3, "{text}");
    assert!(
        text.contains("package ID specification `fork-fixtur`"),
        "{text}"
    );
}
