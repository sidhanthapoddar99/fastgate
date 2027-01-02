//! A test dependency can bring the workspace package back from a registry.

use super::{Sample, fixture, run, write};
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{LIGHT_JOBS, commit};

fn workspace(checks: &str) -> Sample {
    let rust = format!(
        "language: rust\npaths: ['**']\nformat: false\n{checks}\n\
         test:\n  unit: {{ packages: [leaf] }}\n"
    );
    let sample = Sample::with_config(&[("boundaries/rust.yaml", &rust)]);
    let root = sample.dir.path();
    write(root, ".gitignore", "/target\n");
    write(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['leaf']\nexclude = ['vendor']\n",
    );
    write(
        root,
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with = 'local'\n[source.local]\ndirectory = 'vendor'\n",
    );
    write_crate(root, "vendor/leaf", "", "pub fn v() -> i32 { 9 }\n");
    write_crate(
        root,
        "vendor/tool",
        "[dependencies]\nleaf = '0.1.0'\n",
        "pub use leaf::v;\n",
    );
    for name in ["leaf", "tool"] {
        write(
            &root.join("vendor").join(name),
            ".cargo-checksum.json",
            r#"{"files":{},"package":null}"#,
        );
    }
    local_crate(root);
    generate_lockfile(root);
    commit(root, "local package with a registry twin");
    sample
}

fn local_crate(root: &std::path::Path) {
    write_crate(
        root,
        "leaf",
        "[dev-dependencies]\ntool = '0.1.0'\n",
        r#"/// ```
/// assert_eq!(leaf::v(), 42);
/// ```
pub fn v() -> i32 { 42 }
#[test]
fn both() { assert_eq!((v(), tool::v()), (42, 9)); }
"#,
    );
}

#[test]
fn registry_twin_does_not_hide_the_local_test_or_doctest() {
    let sample = workspace("lint: false\ntypecheck: false");
    let (doc, exit) = run(&sample, &["--no-cache"], &[LIGHT_JOBS]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}

fn check(kind: &str, setting: &str, other: &str) {
    let sample = workspace(&format!(
        "{setting}: {{ flags: ['--package=leaf'] }}\n{other}: false"
    ));
    let root = sample.dir.path();
    write(root, "leaf/src/second.rs", "");
    let (doc, exit) = fixture::run_json(
        root,
        &sample.home.path().join("fastgate"),
        &["run", "rust", "--only", kind, "--no-cache", "--json"],
        &[LIGHT_JOBS],
    );
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["verdict"]["targets"]["passed"], 1, "{doc}");
}

#[test]
fn registry_twin_does_not_hide_the_lint_package() {
    check("lint", "lint", "typecheck");
}

#[test]
fn registry_twin_does_not_hide_the_typecheck_package() {
    check("types", "typecheck", "lint");
}
