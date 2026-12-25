//! Model validation and the tree check.

use crate::selection::common::M;
use fastgate_workspace::select::{SelectionKind, check_tree, validate};

fn ids(faults: &[fastgate_diag::Diagnostic]) -> Vec<&str> {
    faults.iter().map(|d| d.code.id).collect()
}

#[test]
fn a_valid_model_has_no_faults() {
    let m = M::new().owner(&["a/**"], "a").target("a");
    assert!(validate(&m.0).is_empty());
}

#[test]
fn every_unknown_name_is_reported_with_its_key() {
    let faults = M::new()
        .owner(&["a/**"], "nobody")
        .reaches("g", &["ghost"])
        .selects("s", &["phantom"])
        .reaching("t", &["missing"])
        .faults();
    assert_eq!(ids(&faults), ["FG4002"; 4]);
    let keys: Vec<_> = faults
        .iter()
        .filter_map(|d| d.location.as_ref()?.key.clone())
        .collect();
    assert_eq!(
        keys,
        [
            "group.g.reaches[0]",
            "group.s.selects[0]",
            "target.t.reaches[0]"
        ],
        "each name is reported at its own place"
    );
}

#[test]
fn at_default_is_a_known_name_but_not_a_declarable_one() {
    let m = M::new().reaches("all", &["@default"]).target("a");
    assert!(validate(&m.0).is_empty());
    let faults = M::new().target("@default").faults();
    assert_eq!(ids(&faults), ["FG4003"]);
}

#[test]
fn a_name_cannot_be_both_a_target_and_a_group() {
    let faults = M::new().target("x").reaches("x", &[]).faults();
    assert_eq!(ids(&faults), ["FG4003"]);
}

#[test]
fn covered_by_must_name_another_target_without_a_loop() {
    let faults = M::new()
        .reaches("g", &[])
        .target_with("a", SelectionKind::Default, &[], &[], &["g", "a"])
        .faults();
    assert_eq!(ids(&faults), ["FG4004", "FG4004"]);
    let keys: Vec<_> = faults
        .iter()
        .filter_map(|d| d.location.as_ref()?.key.clone())
        .collect();
    assert_eq!(keys, ["target.a.covered-by[0]", "target.a.covered-by[1]"]);
    let faults = M::new()
        .target_with("a", SelectionKind::Default, &[], &[], &["b"])
        .target_with("b", SelectionKind::Default, &[], &[], &["a"])
        .faults();
    assert_eq!(ids(&faults), ["FG4004"]);
    assert!(faults[0].cause.contains("a → b → a"), "{}", faults[0].cause);
}

#[test]
fn bad_globs_anywhere_are_reported() {
    let faults = M::new()
        .owner_except(&["/abs"], &["x**"], "a")
        .target_with("a", SelectionKind::Default, &[], &["[z-a]"], &[])
        .untracked_ignored(&["../up"])
        .faults();
    assert_eq!(ids(&faults), ["FG4001"; 4]);
}

fn tracked(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_tree_check_finds_dead_rules_shadowed_rules_and_unowned_files() {
    let c = M::new()
        .owner(&["src/**"], "a")
        .owner(&["src/lib.rs"], "a")
        .owner(&["gone/**"], "a")
        .ignore(&["**/*.md"], &[])
        .target("a")
        .compile();
    let found = check_tree(
        &c,
        &tracked(&["src/lib.rs", "src/main.rs", "README.md", "Makefile"]),
        &|_, _| false,
    );
    assert_eq!(ids(&found), ["FG4011", "FG4010"]);
    assert!(found.iter().all(|d| d.exit_code() == 0), "only warnings");
    assert!(found[0].notes[0].contains("src/lib.rs"));
    assert!(!found.iter().any(|d| d.cause.contains("Makefile")));
}

#[test]
fn overlap_keeps_both_boundaries_active() {
    let c = M::new()
        .boundary("a", &["src/**"])
        .boundary("b", &["src/b/**"])
        .target("a")
        .target("b")
        .compile();
    let found = check_tree(
        &c,
        &tracked(&["src/a.rs", "src/b/1.rs", "src/b/2.rs"]),
        &|_, _| false,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn overlap_works_even_with_an_explicit_rule() {
    let c = M::new()
        .owner(&["src/**"], "a")
        .boundary("a", &["src/**"])
        .boundary("b", &["src/**"])
        .boundary("c", &["src/**"])
        .target("a")
        .target("b")
        .target("c")
        .compile();
    let found = check_tree(&c, &tracked(&["src/x.rs"]), &|_, _| false);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_group_with_work_in_a_selects_list_is_refused_and_an_empty_marker_is_kept() {
    let faults = M::new()
        .selects("scoped", &["api", "browser-suites"])
        .reaches("browser-suites", &["ui"])
        .target("api")
        .target("ui")
        .faults();
    assert_eq!(ids(&faults), ["FG4006"]);
    assert_eq!(
        faults[0].location.as_ref().and_then(|l| l.key.as_deref()),
        Some("group.scoped.selects[1]")
    );
    assert!(
        faults[0].cause.contains("browser-suites"),
        "{}",
        faults[0].cause
    );
    let m = M::new()
        .selects("scoped", &["api", "ctl-typecheck"])
        .reaches("ctl-typecheck", &[])
        .target("api");
    assert!(validate(&m.0).is_empty());
}

/// One glob with so many alternatives that it compiles alone but not into a set.
fn huge_glob() -> String {
    let alts: Vec<String> = (0..20_000).map(|i| format!("d{i}/**/*x*y*z")).collect();
    format!("{{{}}}", alts.join(","))
}

#[test]
fn a_set_too_large_to_build_names_the_set_and_points_at_its_longest_glob() {
    let big = huge_glob();
    let faults = M::new().owner(&["a/**", &big], "t").target("t").faults();
    assert_eq!(ids(&faults), ["FG4001"]);
    assert!(
        faults[0].cause.contains("the `paths` of every rule"),
        "{}",
        faults[0].cause
    );
    assert!(faults[0].location.is_some(), "it points at a glob");
    let faults = M::new()
        .target_with("t", SelectionKind::Default, &[], &[&big], &[])
        .faults();
    assert!(
        faults[0].cause.contains("the `reads` of target `t`"),
        "{}",
        faults[0].cause
    );
}

#[test]
fn the_tree_check_names_an_owner_that_reaches_no_selectable_target() {
    let model = M::new()
        .owner(&["x/**"], "nothing")
        .owner(&["y/**"], "nothing")
        .reaches("nothing", &["canvas"])
        .owner(&["a/**"], "a")
        .target("a")
        .target_with("canvas", SelectionKind::OptIn, &[], &[], &[]);
    let c = model.compile();
    let found = check_tree(&c, &tracked(&["x/1", "y/1", "a/1"]), &|_, _| false);
    let warned: Vec<(&str, String)> = found
        .iter()
        .filter(|d| d.code.id == "FG4013")
        .map(|d| (d.code.id, d.to_string()))
        .collect();
    assert_eq!(warned.len(), 1, "{found:#?}");
    assert!(warned[0].1.contains("`nothing`"), "{}", warned[0].1);
}

#[test]
fn the_tree_check_names_a_reads_glob_that_matches_no_tracked_file() {
    let c = M::new()
        .owner(&["**"], "api")
        .target_with(
            "api",
            SelectionKind::Default,
            &[],
            &["docs/api.md", "docs/moved.md"],
            &[],
        )
        .compile();
    let found = check_tree(&c, &tracked(&["docs/api.md", "src/a.rs"]), &|_, _| false);
    let unread: Vec<String> = found
        .iter()
        .filter(|d| d.code.id == "FG4014")
        .map(ToString::to_string)
        .collect();
    assert_eq!(unread.len(), 1, "{found:#?}");
    assert!(unread[0].contains("`docs/moved.md`"), "{}", unread[0]);
}

#[test]
fn there_is_no_widening_advice_for_paths_in_other_areas() {
    let files = tracked(&["src/code", "vendor/a", "vendor/b", "web/a.js", "README.md"]);
    let model = M::new().target("a").boundary("a", &["src/**"]).compile();
    assert!(check_tree(&model, &files, &|_, _| false).is_empty());
}

#[test]
fn unowned_paths_never_ask_for_a_default_run() {
    let files = tracked(&["Makefile", "docs/a.md", "src/a.rs", "tool/a.go"]);
    let lane = M::new().target("a").boundary("a", &["src/**"]).compile();
    assert!(check_tree(&lane, &files, &|_, _| false).is_empty());
}
