//! One rung's plan: the test rung keeps its test targets, and a check rung keeps the units that
//! follow what the changes selected or reached, as a project can map test targets to check targets.

use crate::selection::common::{M, plan};
use fastgate_workspace::select::{Outcome, Rung, SelectionKind, Why, for_rung, full};

fn model() -> M {
    M::new()
        .ignore(&["**/*.md"], &[])
        .owner(&["Cargo.toml"], "rust-workspace")
        .owner(&["apps/web/**"], "web")
        .owner(&["apps/api/**"], "api")
        .owner(&["scripts/typecheck/**"], "ctl-typecheck")
        .reaches("rust-workspace", &["service"])
        .reaches("ctl-typecheck", &["api"])
        .target("web")
        .target("api")
        .target("service")
        .unit("web-oxlint", Rung::Lint, SelectionKind::Default, &["web"])
        .unit("web-tsc", Rung::Typecheck, SelectionKind::Default, &["web"])
        .unit("api-ruff", Rung::Lint, SelectionKind::Default, &["api"])
        .unit(
            "service-clippy",
            Rung::Lint,
            SelectionKind::Default,
            &["service"],
        )
        .unit(
            "ctl-tsc",
            Rung::Typecheck,
            SelectionKind::Default,
            &["ctl-typecheck"],
        )
        .unit("deep-lint", Rung::Lint, SelectionKind::OptIn, &["web"])
}

fn names(p: &fastgate_workspace::select::Plan) -> Vec<&str> {
    p.run_names().collect()
}

#[test]
fn the_test_rung_never_runs_a_check_unit() {
    let c = model().compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Test).expect("rung plan");
    assert_eq!(names(&p), ["web"]);
    let all = for_rung(&c, full(&c).expect("full"), Rung::Test).expect("rung plan");
    assert_eq!(names(&all), ["api", "service", "web"]);
}

#[test]
fn a_check_rung_runs_the_units_following_what_the_changes_select() {
    let c = model().compile();
    let p = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Lint).expect("rung plan");
    assert_eq!(
        names(&p),
        ["web-oxlint"],
        "the opt-in unit runs only by name"
    );
    assert_eq!(p.run[0].reasons[0].why, Why::Follows { name: "web".into() });
    let t = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Typecheck).expect("rung plan");
    assert_eq!(names(&t), ["web-tsc"]);
}

#[test]
fn a_unit_follows_a_reached_target_and_a_reached_group() {
    let c = model().compile();
    let p = for_rung(&c, plan(&c, &["Cargo.toml"]), Rung::Lint).expect("rung plan");
    assert_eq!(
        names(&p),
        ["service-clippy"],
        "through rust-workspace's reaches"
    );
    let ctl =
        for_rung(&c, plan(&c, &["scripts/typecheck/x.ts"]), Rung::Typecheck).expect("rung plan");
    assert_eq!(
        names(&ctl),
        ["ctl-tsc"],
        "the group itself is reached, not only its targets"
    );
}

#[test]
fn a_change_no_unit_follows_passes_and_a_fallback_runs_every_default_unit() {
    let c = model().compile();
    let none = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Format).expect("rung plan");
    assert!(none.run.is_empty());
    assert_eq!(none.outcome, Outcome::AllIgnored);
    let unowned = for_rung(&c, plan(&c, &["nowhere/x"]), Rung::Lint).expect("rung plan");
    assert_eq!(unowned.outcome, Outcome::Unowned);
    assert_eq!(
        names(&unowned),
        ["api-ruff", "service-clippy", "web-oxlint"]
    );
    let all = for_rung(&c, full(&c).expect("full"), Rung::Typecheck).expect("rung plan");
    assert_eq!(names(&all), ["ctl-tsc", "web-tsc"]);
}

#[test]
fn a_check_unit_owns_no_path_and_a_test_target_follows_nothing() {
    let owned = model()
        .owner(&["apps/web/.oxlintrc.json"], "web-oxlint")
        .faults();
    assert_eq!(owned[0].code.id, "FG9009");
    let follows = model()
        .unit("odd", Rung::Test, SelectionKind::Default, &["web"])
        .faults();
    assert_eq!(follows[0].code.id, "FG9009");
    let unknown = model()
        .unit("x", Rung::Lint, SelectionKind::Default, &["nope"])
        .faults();
    assert_eq!(unknown[0].code.id, "FG4002");
}
