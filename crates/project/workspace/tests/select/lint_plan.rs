//! A check rung's plan never changes the test plan, and holds every unit that follows a name the
//! changes reached, whatever the test plan's outcome.

use crate::selection::common;
use crate::selection::common::{M, plan};
use fastgate_workspace::select::{Outcome, Plan, Rung, SelectionKind, Why, for_rung, full};

fn names(p: &Plan) -> Vec<&str> {
    p.run_names().collect()
}

/// A check unit of `rung` that reads `reads` and follows nothing.
fn reading(mut m: M, name: &str, rung: Rung, reads: &[&str]) -> M {
    m = m.target_with(name, SelectionKind::Default, &[], reads, &[]);
    if let Some(t) = m.0.targets.get_mut(name) {
        t.rung = rung;
    }
    m
}

fn web_and_tools(with_unit: bool) -> M {
    let m = M::new()
        .owner(&["tools/**"], "deep")
        .owner(&["apps/web/**"], "web")
        .target_with("deep", SelectionKind::OptIn, &[], &[], &[])
        .target("web")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"]);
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
    assert_eq!(
        (t.outcome, names(&t)),
        (Outcome::NoTargetReached, vec!["web"])
    );
    let l = for_rung(&with, plan(&with, &["tools/x"]), Rung::Lint).expect("rung plan");
    assert!(names(&l).contains(&"tools-lint"), "{:?}", names(&l));
}

#[test]
fn a_test_covered_by_a_check_unit_is_refused() {
    let faults = M::new()
        .owner(&["apps/web/**"], "web")
        .target_with("web", SelectionKind::Default, &[], &[], &["web-oxlint"])
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"])
        .faults();
    assert_eq!(faults[0].code.id, "FG4004", "{faults:#?}");
}

#[test]
fn covering_applies_between_the_units_of_one_rung() {
    let mut m = M::new()
        .owner(&["apps/web/**"], "web")
        .target("web")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"])
        .unit(
            "web-oxlint-fast",
            Rung::Lint,
            SelectionKind::Default,
            &["web"],
        );
    if let Some(t) = m.0.targets.get_mut("web-oxlint-fast") {
        t.covered_by = common::names("target.web-oxlint-fast.covered-by", &["web-oxlint"]);
    }
    let c = m.compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["web-oxlint"]);
    assert_eq!(p.covered[0].target.name, "web-oxlint-fast");
}

#[test]
fn a_unit_follows_a_group_a_selects_list_names() {
    let c = M::new()
        .owner(&["x/**"], "pick")
        .selects("pick", &["t", "typing"])
        .reaches("typing", &[])
        .target("t")
        .unit(
            "ctl-tsc",
            Rung::Typecheck,
            SelectionKind::Default,
            &["typing"],
        )
        .compile();
    assert_eq!(names(&plan(&c, &["x/1"])), ["t"]);
    let p = for_rung(&c, plan(&c, &["x/1"]), Rung::Typecheck).expect("rung plan");
    assert_eq!(names(&p), ["ctl-tsc"]);
}

#[test]
fn a_unit_follows_a_group_that_lost_the_explanation_to_another() {
    let c = M::new()
        .owner(&["x/**"], "both")
        .reaches("both", &["a", "b"])
        .reaches("a", &["t"])
        .reaches("b", &["t"])
        .target("t")
        .unit("b-lint", Rung::Lint, SelectionKind::Default, &["b"])
        .compile();
    let p = for_rung(&c, plan(&c, &["x/1"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["b-lint"]);
}

#[test]
fn a_unit_follows_a_group_whose_branch_ends_in_an_opt_in_test() {
    let c = M::new()
        .owner(&["x/**"], "o")
        .reaches("o", &["g", "web"])
        .reaches("g", &["deep"])
        .target_with("deep", SelectionKind::OptIn, &[], &[], &[])
        .target("web")
        .unit("g-lint", Rung::Lint, SelectionKind::Default, &["g"])
        .compile();
    let p = for_rung(&c, plan(&c, &["x/1"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["g-lint"]);
}

#[test]
fn a_fallback_keeps_the_affected_units_a_known_change_reached() {
    let c = M::new()
        .owner(&["apps/web/**"], "web")
        .target("web")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"])
        .unit("web-focus", Rung::Lint, SelectionKind::Affected, &["web"])
        .compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts", "nowhere/x"]), Rung::Lint).expect("rung plan");
    assert_eq!(p.outcome, Outcome::Unowned);
    assert_eq!(names(&p), ["web-focus", "web-oxlint"]);
}

#[test]
fn a_follower_names_the_path_that_reached_it() {
    let c = M::new()
        .owner(&["apps/web/**"], "web")
        .target("web")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"])
        .compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Lint).expect("rung plan");
    let r = &p.run[0].reasons[0];
    assert_eq!(r.why, Why::Follows { name: "web".into() });
    assert_eq!(r.path.as_deref(), Some("apps/web/a.ts"));
}

#[test]
fn a_check_unit_is_named_in_no_reaches_or_selects() {
    let base = || {
        M::new().owner(&["apps/web/**"], "web").target("web").unit(
            "web-oxlint",
            Rung::Lint,
            SelectionKind::Default,
            &["web"],
        )
    };
    assert_eq!(
        base().reaches("grp", &["web-oxlint"]).faults()[0].code.id,
        "FG9009"
    );
    assert_eq!(
        base().selects("grp", &["web-oxlint"]).faults()[0].code.id,
        "FG9009"
    );
}

#[test]
fn a_default_unit_that_no_change_can_select_is_refused() {
    let faults = M::new()
        .target("web")
        .unit("orphan", Rung::Lint, SelectionKind::Default, &[])
        .faults();
    assert_eq!(faults[0].code.id, "FG9009");
}

#[test]
fn the_full_run_is_every_default_unit_of_the_rung() {
    let c = web_and_tools(true).compile();
    let all = for_rung(&c, full(&c).expect("full"), Rung::Lint).expect("rung plan");
    assert_eq!(names(&all), ["tools-lint", "web-oxlint"]);
}

#[test]
fn an_ignored_path_with_only_check_readers_does_not_change_the_test_plan() {
    let base = || M::new().ignore(&["docs/**"], &[]);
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
fn a_follower_of_a_direct_default_set_retains_its_trigger() {
    let c = M::new()
        .owner(&["shared/**"], "group")
        .selects("group", &["@default"])
        .target("web")
        .unit(
            "wide-lint",
            Rung::Lint,
            SelectionKind::Affected,
            &["@default"],
        )
        .compile();
    let p = for_rung(&c, plan(&c, &["shared/data"]), Rung::Lint).expect("rung plan");
    assert_eq!(names(&p), ["wide-lint"]);
    assert_eq!(
        p.run[0].reasons[0].why,
        Why::Follows {
            name: "@default".into()
        }
    );
}

#[test]
fn reusing_the_test_plan_keeps_the_check_readers() {
    let c = reading(
        M::new().ignore(&["tools/**"], &[]),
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
        M::new().ignore(&["tools/**"], &[]),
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
fn full_and_fallback_check_plans_require_a_default_unit_in_the_rung() {
    let c = M::new()
        .target("web")
        .unit("style", Rung::Lint, SelectionKind::Affected, &["web"])
        .compile();
    for test in [full(&c).expect("full test plan"), plan(&c, &["unknown/x"])] {
        let fault = for_rung(&c, test, Rung::Lint).expect_err("no default lint unit");
        assert_eq!(fault.code.id, "FG4020");
    }
}

#[test]
fn a_check_follow_chain_uses_the_path_that_reached_its_first_target() {
    let c = M::new()
        .owner(&["src/**"], "web")
        .target("web")
        .unit(
            "style",
            Rung::Lint,
            SelectionKind::Affected,
            &["web", "types"],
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
fn a_follower_cycle_needs_a_reachable_anchor() {
    let make = || {
        M::new()
            .target("web")
            .unit(
                "style",
                Rung::Lint,
                SelectionKind::Affected,
                &["types", "web"],
            )
            .unit("types", Rung::Lint, SelectionKind::Affected, &["style"])
    };
    let faults = make().faults();
    assert_eq!(faults.len(), 2);
    assert!(
        faults
            .iter()
            .all(|fault| fault.code.id == "FG9009" && fault.cause.contains("no reachable trigger"))
    );
    let anchored = make().owner(&["src/**"], "web").compile();
    let got = for_rung(&anchored, plan(&anchored, &["src/a"]), Rung::Lint).expect("anchored plan");
    assert_eq!(names(&got), ["style", "types"]);
}

#[test]
fn an_owned_change_cannot_pass_a_rung_whose_trigger_excluded_it() {
    let c = M::new()
        .owner_except(&["src/**"], &["src/**"], "web")
        .owner(&["src/**", "misc/**"], "fallback")
        .target("web")
        .target("fallback")
        .unit(
            "style",
            Rung::Lint,
            SelectionKind::Affected,
            &["types", "web"],
        )
        .unit("types", Rung::Lint, SelectionKind::Affected, &["style"])
        .compile();
    let fault = for_rung(&c, plan(&c, &["src/a"]), Rung::Lint).expect_err("a trigger was excluded");
    assert_eq!(fault.code.id, "FG4021");
    let unrelated = for_rung(&c, plan(&c, &["misc/a"]), Rung::Lint).expect("unrelated");
    assert_eq!(unrelated.outcome, Outcome::AllIgnored);
}

#[test]
fn an_unrelated_selected_unit_does_not_hide_an_excluded_check_trigger() {
    let mut m = M::new()
        .owner_except(&["src/**"], &["src/skipped/**"], "web")
        .owner(&["src/skipped/**"], "fallback")
        .owner(&["misc/**"], "other")
        .target("web")
        .target("fallback")
        .target("other")
        .unit(
            "style",
            Rung::Lint,
            SelectionKind::Affected,
            &["types", "web"],
        )
        .unit("types", Rung::Lint, SelectionKind::Affected, &["style"])
        .unit(
            "other-lint",
            Rung::Lint,
            SelectionKind::Affected,
            &["other"],
        );
    m.0.targets.get_mut("types").expect("types").covered_by =
        common::names("covered-by", &["style"]);
    let c = m.compile();
    let skip = "src/skipped/a";
    let misc = "misc/a";
    let fault = for_rung(&c, plan(&c, &[skip, misc]), Rung::Lint).expect_err("uncovered trigger");
    assert_eq!(fault.code.id, "FG4021");
    let covered = for_rung(&c, plan(&c, &[skip, misc, "src/live/a"]), Rung::Lint)
        .expect("the affected units are selected or covered");
    assert_eq!(names(&covered), ["other-lint", "style"]);
    assert_eq!(covered.covered[0].target.name, "types");
}
