//! New-form regression tests for custom `reads`, resource declarations, transitive `depends-on`,
//! recipe-created `root`, and Cargo `workspace.exclude` test profiles.

use super::Project;
use crate::common::cargo::generate_lockfile;
use crate::common::target;
use crate::limits::RUN_MEMORY;

/// Row 8: a `custom` check without `reads:` always runs fresh, yet it must still select on edits
/// to `boundary.reads` and `custom.looks`.
#[test]
fn a_custom_without_reads_still_selects_on_boundary_reads_and_looks() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\nreads: ['shared/cfg.txt']\ncustom:\n  \
             t: { type: test, run: ['true'], looks: ['flag.txt'] }\n",
        ),
        ("app/code", "1\n"),
        ("shared/cfg.txt", "1\n"),
    ]);
    let planned = || {
        let (doc, exit) = project.ask(&["plan", "--changed", "HEAD"]);
        assert_eq!(exit, 0, "{doc}");
        doc["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    project.write("shared/cfg.txt", "2\n");
    assert_eq!(planned(), ["app.t"], "boundary.reads must select custom");
    project.commit("cfg edit");
    project.write("flag.txt", "on\n");
    assert_eq!(planned(), ["app.t"], "custom.looks must select custom");
}

/// Row 10: an uncommitted edit to a service's YAML file under `.fastgate/resources/` prevents
/// reusing an earlier pass until committed.
#[test]
fn an_uncommitted_service_file_prevents_pass_reuse() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/resources/svc.yaml",
            "services:\n  api:\n    run: ['true']\n    cleanup: ['true']\n    reads: []\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  \
             t: { type: test, run: ['true'], reads: [], resources: [svc.api] }\n",
        ),
        ("app/code", "1\n"),
    ]);
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "fresh", "{doc}");
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "reused", "{doc}");
    // A comment-only edit keeps the ServiceDef digest identical, so only uncommitted-declaration
    // enforcement prevents reusing the old pass.
    project.write(
        ".fastgate/resources/svc.yaml",
        "# uncommitted edit\nservices:\n  api:\n    run: ['true']\n    cleanup: ['true']\n    reads: []\n",
    );
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        target(&doc, "app.t")["cache"]["state"],
        "fresh",
        "uncommitted .fastgate/resources/svc.yaml must prevent reuse: {doc}"
    );
}

/// Row 11: a service that `depends-on` a `reuse: false` service must never allow checks using it
/// to reuse passes.
#[test]
fn a_service_depending_on_a_reuse_false_service_never_reuses_passes() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/resources/svc.yaml",
            "services:\n  \
             base:\n    run: ['true']\n    cleanup: ['true']\n    reads: []\n    reuse: false\n  \
             app:\n    depends-on: [base]\n    run: ['true']\n    cleanup: ['true']\n    reads: []\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  \
             t: { type: test, run: ['true'], reads: [], resources: [svc.app] }\n",
        ),
        ("app/code", "1\n"),
    ]);
    for round in [1, 2] {
        let (doc, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "round {round}: {doc}");
        assert_eq!(
            target(&doc, "app.t")["cache"]["state"],
            "fresh",
            "round {round}: transitive reuse: false must prevent reuse: {doc}"
        );
    }
}

/// Row 13: on a clean checkout where a check's `root` directory does not exist yet because its
/// recipe creates it, looking up the check before the recipe runs must not fail with "its root
/// does not exist", and running it must pass and reuse its pass.
#[test]
fn a_check_whose_root_is_created_by_its_recipe_runs_and_caches_on_a_clean_checkout() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/make_dir.yaml",
            "run: [sh, -c, 'mkdir -p dist/app && echo ok > dist/app/word.txt && echo ok > stamp']\n\
             reads: [spec]\nwrites: ['stamp']\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  \
             t:\n    type: test\n    root: dist/app\n    recipes: [make_dir]\n    \
             run: [grep, -qx, ok, word.txt]\n    reads: []\n",
        ),
        ("app/code", "1\n"),
        ("spec", "1\n"),
        (".gitignore", "dist\nstamp\n"),
    ]);
    assert!(!project.root().join("dist/app").exists());
    // Run 1 creates `dist/app` and `stamp`, and stores a pass.
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "fresh", "{doc}");
    // Remove `dist/app` while `stamp` stays so `make_dir` is cached and `why app.t` snapshots
    // `app.t` while `dist/app` is missing: it must NOT fail with "its `root`, `dist/app`, does
    // not exist".
    std::fs::remove_dir_all(project.root().join("dist")).unwrap();
    let (why_doc, why_exit) = project.ask(&["why", "app.t"]);
    assert_eq!(why_exit, 0, "{why_doc}");
    assert!(
        !why_doc.to_string().contains("does not exist"),
        "prepared root must not fail lookup before recipe runs: {why_doc}"
    );
    // Clean checkout (both `dist/` and `stamp` gone): `run` recreates `dist/app` via `make_dir`
    // and reuses the stored pass.
    std::fs::remove_file(project.root().join("stamp")).unwrap();
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app.t")["cache"]["state"], "reused", "{doc}");
}

/// Task D: a Cargo workspace with `workspace.exclude` must not emit a `profile-…` override for an
/// excluded crate, which would otherwise make Cargo exit with an error.
#[test]
fn a_cargo_workspace_exclude_crate_does_not_break_test_profile() {
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/languages/rust.yaml",
            "profile: { opt-level: 0, debug: false, incremental: false }\n",
        ),
        (
            ".fastgate/boundaries/rust.yaml",
            "paths: ['crates/**']\nlanguage: rust\nroot: .\nlint: false\nformat: false\ntypecheck: false\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = ['crates/*']\nexclude = ['crates/excluded']\nresolver = '3'\n",
        ),
        (
            "crates/a/Cargo.toml",
            "[package]\nname = 'a'\nversion = '0.1.0'\nedition = '2024'\n",
        ),
        ("crates/a/src/lib.rs", "#[test] fn ok() {}\n"),
        (
            "crates/excluded/Cargo.toml",
            "[package]\nname = 'excluded'\nversion = '0.1.0'\nedition = '2024'\n",
        ),
        ("crates/excluded/src/lib.rs", "pub fn unused() {}\n"),
    ]);
    generate_lockfile(project.root());
    project.commit("lockfile");
    project.env.push(RUN_MEMORY);
    let (doc, exit) = project.ask(&["run"]);
    assert_eq!(exit, 0, "excluded crate must not break test profile: {doc}");
}
