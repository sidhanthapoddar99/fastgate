//! A Cargo call builds a check only once every recipe that the check waits for has run, even while a
//! check that needs no recipe starts beside those recipes.

use super::rust_pool::{boundary, workspace_of};
use crate::common::target;
use std::fs;

/// `a` and `b` run once their recipe `generate` made the file that `a`'s build script reads. `c`
/// needs no recipe and starts beside it, and the recipe passes only once one of `c`'s cases ran, so
/// `c`'s build runs while the recipe still runs. A recipe that waited in vain fails the run. `a`, `b`
/// and `c` build the same way, but a call for `c` must not build `a`, whose build script marks a build
/// before the file is there: the build would pass on an input that the recipe had not made yet.
#[test]
fn a_check_beside_a_recipe_builds_no_other_check_that_waits_for_it() {
    let groups = "a: { packages: [a], programs: [lib], recipes: [generate] }\n\
                  b: { packages: [b], programs: [lib], recipes: [generate] }\n\
                  c: { packages: [c], programs: [lib] }";
    let generate = "run: [sh, -c, 'i=0; while [ ! -e c-ran ]; do [ $i -lt 400 ] || exit 1; \
                    sleep 0.05; i=$((i+1)); done; touch generated']\nlimit: 30s\nreuse: false\n";
    let config = [
        ("boundaries/rust.yaml", &*boundary(groups)),
        ("recipes/generate.yaml", generate),
    ];
    let c = "#[test] fn c() { std::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../c-ran\"), \"\").unwrap(); }\n";
    let sample = workspace_of(
        &config,
        &[
            ("a", "#[test] fn a() {}\n"),
            ("b", "#[test] fn b() {}\n"),
            ("c", c),
        ],
    );
    sample.machine("cpu=4");
    fs::write(
        sample.dir.path().join("a/build.rs"),
        r#"fn main() {
    let generated = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../generated");
    println!("cargo::rerun-if-changed={}", generated.display());
    if !generated.exists() {
        std::fs::write(generated.with_file_name("built-early"), "").unwrap();
    }
}
"#,
    )
    .expect("build script");
    let path = std::env::var("PATH").unwrap_or_default();
    let (doc, exit) = super::rust_group::run(&sample, &["rust.a", "rust.b", "rust.c"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "rust.c")["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert!(
        !sample.dir.path().join("built-early").exists(),
        "`a` was built before its recipe ran: {doc}"
    );
}
