//! A Cargo call builds a target only once every step that target waits for has run, its parent's
//! steps included, even while a target that needs no step starts beside those steps.

use super::rust_pool::workspace;
use crate::common::target;
use std::fs;

/// `ab` runs the parts `a` and `b` once its step `generate` made the file `a`'s build script
/// reads. `c` needs no step and starts beside it, and the step passes only once one of `c`'s cases
/// ran, so `c`'s build runs while the step still runs; a step that waited in vain fails the run. `a`, `b` and `c` build the same way, but a
/// call for `c` must not build `a`, whose build script marks a build before the file is there: the
/// build would pass on an input the step had not made yet.
#[test]
fn a_target_beside_a_step_builds_no_part_whose_parent_waits_for_it() {
    let rust = |name: &str| {
        format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\nselection = 'opt-in'\n"
        )
    };
    let config = format!(
        "[machine]\ncpu = '4'\n[step.generate]\ncommand = ['sh', '-c', {wait}]\ntimeout = '30s'\n\
         {}{}[target.ab]\nrunner = 'parts'\nparts = ['a', 'b']\nneeds = ['generate']\n\
         [target.c]\nrunner = 'rust'\npackages = ['c']\nlib = true\n",
        rust("a"),
        rust("b"),
        wait = "'i=0; while [ ! -e c-ran ]; do [ $i -lt 400 ] || exit 1; sleep 0.05; i=$((i+1)); done; touch generated'",
    );
    let c = "#[test] fn c() { std::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../c-ran\"), \"\").unwrap(); }\n";
    let sample = workspace(
        &config,
        &[
            ("a", "#[test] fn a() {}\n"),
            ("b", "#[test] fn b() {}\n"),
            ("c", c),
        ],
    );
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
    let (doc, exit) = super::rust_group::run(&sample, &["ab", "c"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "c")["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert!(
        !sample.dir.path().join("built-early").exists(),
        "`a` was built before its parent's step ran: {doc}"
    );
}

/// New-form equivalent: `rust.a` and `rust.b` wait for recipe `generate`, while `rust.c` needs no
/// recipe and starts beside it. `rust.c`'s Cargo build must not compile `a` before `generate`
/// finishes.
#[test]
fn a_check_beside_a_recipe_builds_no_other_check_that_waits_for_it() {
    use crate::common::cargo::{generate_lockfile, write_workspace};
    use crate::common::{Sample, commit};
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = fs::remove_dir_all(root.join(".fastgate"));
    let _ = fs::remove_file(root.join("fastgate.toml"));
    sample.write(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
    sample.write(
        ".fastgate/boundaries/rust.yaml",
        "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  a: { packages: [a], programs: [lib], recipes: [generate] }\n  \
         b: { packages: [b], programs: [lib], recipes: [generate] }\n  \
         c: { packages: [c], programs: [lib] }\n",
    );
    sample.write(
        ".fastgate/recipes/generate.yaml",
        "run: [sh, -c, 'i=0; while [ ! -e c-ran ]; do [ $i -lt 400 ] || exit 1; \
         sleep 0.05; i=$((i+1)); done; touch generated']\nlimit: 30s\nreuse: false\n",
    );
    let c = "#[test] fn c() { std::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../c-ran\"), \"\").unwrap(); }\n";
    write_workspace(
        root,
        &[
            ("a", "", "#[test] fn a() {}\n"),
            ("b", "", "#[test] fn b() {}\n"),
            ("c", "", c),
        ],
    );
    generate_lockfile(root);
    sample.write(".gitignore", "target\ngenerated\nc-ran\nbuilt-early\n");
    fs::write(
        root.join("a/build.rs"),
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
    commit(root, "new-form workspace");
    let path = std::env::var("PATH").unwrap_or_default();
    let (doc, exit) = super::rust_group::run(&sample, &["rust.a", "rust.b", "rust.c"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "rust.c")["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert!(
        !root.join("built-early").exists(),
        "`a` was built before its recipe ran: {doc}"
    );
}
