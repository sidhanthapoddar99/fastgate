//! A check rung's plan never changes the test plan, and holds every unit that follows a name the
//! changes reached, whatever the test plan's outcome.

use crate::selection::common::{M, plan};
use fastgate_workspace::select::{Outcome, Plan, Rung, SelectionKind, Why, for_rung, full};

fn names(p: &Plan) -> Vec<&str> {
    p.run_names().collect()
}

/// A check unit of `rung` that reads `reads` and follows nothing.
fn reading(mut m: M, name: &str, rung: Rung, reads: &[&str]) -> M {
    m = m.target_with(name, SelectionKind::Default, reads);
    if let Some(t) = m.0.targets.get_mut(name) {
        t.rung = rung;
    }
    m
}

fn web_and_tools(with_unit: bool) -> M {
    let m = M::new()
        .boundary("tool-files", &["tools/**"], &["deep"])
        .boundary("web-files", &["apps/web/**"], &["web"])
        .target_with("deep", SelectionKind::OptIn, &[])
        .target("web")
        .unit(
            "web-oxlint",
            Rung::Lint,
            SelectionKind::Default,
            &["web-files"],
        );
    if with_unit {
        reading(m, "tools-lint", Rung::Lint, &["tools/**"])
    } else {
        m
    }
}

#[test]
fn a_check_unit_that_reads_a_path_never_changes_the_test_plan() {
    for paths in [
        &["tools/x"][..],
        &["apps/web/a.ts"],
        &["tools/x", "apps/web/a.ts"],
        &["nowhere"],
    ] {
        let without = web_and_tools(false).compile();
        let with = web_and_tools(true).compile();
        let a = for_rung(&without, plan(&without, paths), Rung::Test).expect("rung plan");
        let b = for_rung(&with, plan(&with, paths), Rung::Test).expect("rung plan");
        assert_eq!((a.outcome, names(&a)), (b.outcome, names(&b)), "{paths:?}");
    }
    let with = web_and_tools(true).compile();
    let t = for_rung(&with, plan(&with, &["tools/x"]), Rung::Test).expect("rung plan");
    assert_eq!((t.outcome, names(&t)), (Outcome::AllIgnored, vec![]));
    let l = for_rung(&with, plan(&with, &["tools/x"]), Rung::Lint).expect("rung plan");
    assert!(names(&l).contains(&"tools-lint"), "{:?}", names(&l));
}

#[test]
fn a_unit_follows_a_boundary_that_lost_the_explanation_to_another() {
    let c = M::new()
        .boundary("base-files", &["x/**"], &["a-files", "b-files"])
        .reaches("a-files", &["t-files"])
        .reaches("b-files", &["t-files"])
        .reaches("t-files", &["t"])
        .target("t")
        .unit("b-lint", Rung::Lint, SelectionKind::Default, &["b-files"])
        .compile();
    let p = for_rung(&c, plan(&c, &["x/1"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["b-lint"]);
}

#[test]
fn a_unit_follows_a_boundary_whose_branch_ends_in_an_opt_in_test() {
    let c = M::new()
        .boundary("base-files", &["x/**"], &["g-files", "web-files"])
        .reaches("g-files", &["deep"])
        .reaches("web-files", &["web"])
        .target_with("deep", SelectionKind::OptIn, &[])
        .target("web")
        .unit("g-lint", Rung::Lint, SelectionKind::Default, &["g-files"])
        .compile();
    let p = for_rung(&c, plan(&c, &["x/1"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["g-lint"]);
}

/// The boundary `web-files` with the test target `web`.
fn web(glob: &str) -> M {
    M::new()
        .boundary("web-files", &[glob], &["web"])
        .target("web")
}

#[test]
fn an_unowned_path_leaves_the_other_paths_affected_units_alone() {
    let follows = &["web-files"];
    let c = web("apps/web/**")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, follows)
        .unit("web-focus", Rung::Lint, SelectionKind::Affected, follows)
        .compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts", "nowhere/x"]), Rung::Lint).expect("rung plan");
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(names(&p), ["web-focus", "web-oxlint"]);
}

#[test]
fn a_follower_names_the_path_that_reached_it() {
    let follows = &["web-files"];
    let c = web("apps/web/**")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, follows)
        .compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Lint).expect("rung plan");
    let r = &p.run[0].reasons[0];
    let name = "web-files".into();
    assert_eq!(r.why, Why::Follows { name });
    assert_eq!(r.path.as_deref(), Some("apps/web/a.ts"));
}

#[test]
fn the_full_run_is_every_default_unit_of_the_rung() {
    let c = web_and_tools(true).compile();
    let all = for_rung(&c, full(&c).expect("full"), Rung::Lint).expect("rung plan");
    assert_eq!(names(&all), ["tools-lint", "web-oxlint"]);
}

#[test]
fn an_ignored_path_with_only_check_readers_does_not_change_the_test_plan() {
    let base = || web("docs/**");
    let plain = base().compile();
    let with = reading(base(), "docs-lint", Rung::Lint, &["docs/**"]).compile();
    let changes = &["docs/a.md"];
    let test = for_rung(&with, plan(&with, changes), Rung::Test).expect("rung plan");
    assert_eq!(test, plan(&plain, changes));
    let lint = for_rung(&with, plan(&with, changes), Rung::Lint).expect("rung plan");
    assert_eq!(lint.outcome, Outcome::Selected);
    assert_eq!(names(&lint), ["docs-lint"]);
}

#[test]
fn reusing_the_test_plan_keeps_the_check_readers() {
    let c = reading(
        web("tools/**").ignore(&["tools/**"]),
        "style",
        Rung::Lint,
        &["tools/**"],
    )
    .compile();
    let raw = plan(&c, &["tools/x"]);
    let test = for_rung(&c, raw.clone(), Rung::Test).expect("test plan");
    assert!(test.paths[0].readers.is_empty());
    let lint = for_rung(&c, raw, Rung::Lint).expect("lint plan");
    assert_eq!(names(&lint), ["style"]);
    assert_eq!(for_rung(&c, test, Rung::Lint).expect("derived lint"), lint);
}

#[test]
fn check_followers_keep_their_reader_trigger_on_the_original_plan() {
    let c = reading(
        web("tools/**").ignore(&["tools/**"]),
        "style",
        Rung::Lint,
        &["tools/**"],
    )
    .unit(
        "types",
        Rung::Typecheck,
        SelectionKind::Affected,
        &["style"],
    )
    .compile();
    let raw = plan(&c, &["tools/x"]);
    let types = for_rung(&c, raw, Rung::Typecheck).expect("typecheck plan");
    assert_eq!(names(&types), ["types"]);
    assert_eq!(
        types.run[0].reasons[0].why,
        Why::Follows {
            name: "style".into()
        }
    );
    assert_eq!(types.run[0].reasons[0].path.as_deref(), Some("tools/x"));
}

#[test]
fn only_a_full_check_needs_a_unit_of_the_rung_that_runs_unasked() {
    let c = web("src/**")
        .unit("style", Rung::Lint, SelectionKind::OptIn, &["web-files"])
        .compile();
    let fault = for_rung(&c, full(&c).unwrap(), Rung::Lint).expect_err("no default lint unit");
    assert_eq!(fault.code.id, "FG4020");
    let outside = for_rung(&c, plan(&c, &["unknown/x"]), Rung::Lint).unwrap();
    assert!(outside.run.is_empty());
}

#[test]
fn a_check_follow_chain_uses_the_path_that_reached_its_first_target() {
    let c = web("src/**")
        .unit(
            "style",
            Rung::Lint,
            SelectionKind::Affected,
            &["web-files", "types"],
        )
        .unit(
            "types",
            Rung::Typecheck,
            SelectionKind::Affected,
            &["style"],
        )
        .compile();
    let plan = for_rung(&c, plan(&c, &["src/a"]), Rung::Typecheck).expect("typecheck plan");
    assert_eq!(names(&plan), ["types"]);
    assert_eq!(plan.run[0].reasons[0].path.as_deref(), Some("src/a"));
}

#[test]
fn units_that_follow_each_other_run_for_the_boundary_that_one_of_them_follows() {
    let c = web("src/**")
        .unit(
            "style",
            Rung::Lint,
            SelectionKind::Affected,
            &["types", "web-files"],
        )
        .unit("types", Rung::Lint, SelectionKind::Affected, &["style"])
        .compile();
    let got = for_rung(&c, plan(&c, &["src/a"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&got), ["style", "types"]);
}

/// A line with `!` takes a path out of its own boundary alone. The checks of the other boundary
/// that has the path run, and the ones that were left out are no fault.
#[test]
fn a_path_that_one_boundary_takes_out_runs_only_the_checks_of_the_other() {
    let c = M::new()
        .boundary_except("a-files", &["a/**"], &["a/x/**"], &["a"])
        .boundary("x-files", &["a/x/**"], &["x"])
        .target("a")
        .target("x")
        .unit("a-lint", Rung::Lint, SelectionKind::Default, &["a-files"])
        .unit("x-lint", Rung::Lint, SelectionKind::Default, &["x-files"])
        .compile();
    for (path, test, lint) in [("a/x/f", "x", "x-lint"), ("a/f", "a", "a-lint")] {
        let made = plan(&c, &[path]);
        assert_eq!(names(&made), [test], "{path}");
        let made = for_rung(&c, made, Rung::Lint).expect("rung plan");
        assert_eq!(names(&made), [lint], "{path}");
    }
}
