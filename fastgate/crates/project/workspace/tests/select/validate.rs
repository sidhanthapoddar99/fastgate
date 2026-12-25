//! Model validation and the tree check.

use crate::selection::common::M;
use fastgate_workspace::select::{SelectionKind, check_tree, validate};

fn ids(faults: &[fastgate_diag::Diagnostic]) -> Vec<&str> {
    faults.iter().map(|d| d.code.id).collect()
}

#[test]
fn a_valid_model_has_no_faults() {
    let m = M::new().boundary("a-files", &["a/**"], &["a"]).target("a");
    assert!(validate(&m.0).is_empty());
}

#[test]
fn bad_globs_anywhere_are_reported() {
    let faults = M::new()
        .boundary_except("a-files", &["/abs"], &["x**"], &["a"])
        .target_with("a", SelectionKind::Default, &["[z-a]"])
        .untracked_ignored(&["../up"])
        .faults();
    assert_eq!(ids(&faults), ["FG4001"; 4]);
}

fn tracked(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_tree_check_finds_a_boundary_without_a_file_and_no_other_fault() {
    let c = M::new()
        .boundary("a-files", &["src/**"], &["a"])
        .boundary("lib-files", &["src/lib.rs"], &["a"])
        .boundary("gone-files", &["gone/**"], &["a"])
        .target("a")
        .compile();
    let files = tracked(&["src/lib.rs", "src/main.rs", "README.md", "Makefile"]);
    let found = check_tree(&c, &files, &|_, _| false);
    assert_eq!(ids(&found), ["FG4010"]);
    assert_eq!(found[0].exit_code(), 0, "only a warning");
    assert!(found[0].cause.contains("`gone-files`"), "{}", found[0]);
}

#[test]
fn overlap_keeps_both_boundaries_active() {
    let c = M::new()
        .boundary("a-files", &["src/**"], &["a"])
        .boundary("b-files", &["src/b/**"], &["b"])
        .target("a")
        .target("b")
        .compile();
    let files = tracked(&["src/a.rs", "src/b/1.rs", "src/b/2.rs"]);
    let found = check_tree(&c, &files, &|_, _| false);
    assert!(found.is_empty(), "{found:?}");
}

/// One glob with so many alternatives that it compiles alone but not into a set.
fn huge_glob() -> String {
    let alts: Vec<String> = (0..20_000).map(|i| format!("d{i}/**/*x*y*z")).collect();
    format!("{{{}}}", alts.join(","))
}

#[test]
fn a_set_too_large_to_build_names_the_set_and_points_at_its_longest_glob() {
    let big = huge_glob();
    let faults = M::new()
        .boundary("t-files", &["a/**", &big], &["t"])
        .target("t")
        .faults();
    assert_eq!(ids(&faults), ["FG4001"]);
    assert!(
        faults[0].cause.contains("the `paths` of every"),
        "{}",
        faults[0].cause
    );
    assert!(faults[0].location.is_some(), "it points at a glob");
    let faults = M::new()
        .target_with("t", SelectionKind::Default, &[&big])
        .faults();
    assert!(
        faults[0].cause.contains("the `reads` of target `t`"),
        "{}",
        faults[0].cause
    );
}

#[test]
fn the_tree_check_names_a_reads_glob_that_matches_no_tracked_file() {
    let c = M::new()
        .boundary("api-files", &["**"], &["api"])
        .target_with(
            "api",
            SelectionKind::Default,
            &["docs/api.md", "docs/moved.md"],
        )
        .compile();
    let files = tracked(&["docs/api.md", "src/a.rs"]);
    let found = check_tree(&c, &files, &|_, _| false);
    assert_eq!(ids(&found), ["FG4014"], "{found:#?}");
    assert!(found[0].cause.contains("`docs/moved.md`"), "{}", found[0]);
}

#[test]
fn a_file_of_no_boundary_gives_no_warning() {
    let c = M::new()
        .boundary("a-files", &["src/**"], &["a"])
        .target("a")
        .compile();
    let files = tracked(&["src/a.rs", "vendor/a", "web/a.js", "Makefile", "docs/a.md"]);
    assert!(check_tree(&c, &files, &|_, _| false).is_empty());
}

#[test]
fn a_negated_reads_glob_gives_no_fg4014() {
    let c = M::new()
        .boundary("api-files", &["src/**"], &["api"])
        .target_with(
            "api",
            SelectionKind::Default,
            &["docs/**", "!docs/draft/**"],
        )
        .compile();
    let files = tracked(&["src/a.rs", "docs/api.md"]);
    let found = check_tree(&c, &files, &|_, _| false);
    assert!(found.is_empty(), "{found:#?}");
}
