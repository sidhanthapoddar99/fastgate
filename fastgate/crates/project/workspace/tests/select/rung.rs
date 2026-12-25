//! One rung's plan: the test rung keeps its test targets, and a check rung keeps the units that
//! follow what the changes selected or reached, as a project can map test targets to check targets.

use crate::selection::common::{M, plan};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::select::{
    Outcome, Reason, Rung, SelectionKind, Unseen, Why, deciding_rules, for_rung, full, with_unseen,
};
use std::collections::BTreeSet;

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

/// The key of a unit asks the rules this way round, so both must give the same answer.
#[test]
fn the_rules_that_lead_to_a_unit_are_the_ones_that_select_it() {
    let c = model().compile();
    let mut selected = 0;
    for path in [
        "Cargo.toml",
        "apps/api/main.py",
        "apps/web/a.ts",
        "nowhere/x",
        "scripts/typecheck/x.ts",
    ] {
        let deciding = deciding_rules(&c, path, Tracking::Tracked);
        for rung in [Rung::Lint, Rung::Typecheck] {
            let plan = for_rung(&c, plan(&c, &[path]), rung).expect("rung plan");
            let led = c.model().targets.iter().filter(|(name, target)| {
                let rules = &c.leads().to(name).unwrap().rules;
                (target.rung, target.selection) == (rung, SelectionKind::Default)
                    && deciding.iter().any(|rule| rules.contains(rule))
            });
            let led: Vec<_> = led.map(|(name, _)| name.as_str()).collect();
            assert_eq!(led, names(&plan), "{path}");
            selected += led.len();
        }
    }
    assert!(selected > 0);
}

#[test]
fn a_change_no_unit_follows_and_a_path_outside_every_boundary_select_nothing() {
    let c = model().compile();
    let none = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Format).expect("rung plan");
    assert!(none.run.is_empty());
    assert_eq!(none.outcome, Outcome::AllIgnored);
    let unowned = for_rung(&c, plan(&c, &["nowhere/x"]), Rung::Lint).expect("rung plan");
    assert_eq!(unowned.outcome, Outcome::AllIgnored);
    assert!(names(&unowned).is_empty());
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

/// A pass that counts a file Git never lists adds its target to a plan, beside what the changes
/// selected, and keeps out what Git's changes would keep out: another rung, an opt-in unit and a
/// name the model does not know.
#[test]
fn a_target_whose_pass_counts_an_unseen_file_joins_the_plan_of_its_rung() {
    let c = model().compile();
    let moved = |path: &str| Reason {
        path: Some(path.into()),
        why: Why::Unseen {
            by: Unseen::Moved,
            kept_by: None,
        },
    };
    let unseen = |names: &[&str]| -> Vec<(String, Reason)> {
        let picks = names
            .iter()
            .map(|name| ((*name).to_owned(), moved("dist/data.json")));
        picks.collect()
    };
    let nothing = for_rung(&c, plan(&c, &[]), Rung::Test).expect("rung plan");
    assert_eq!(nothing.outcome, Outcome::NothingChanged);
    let p = with_unseen(
        &c,
        nothing,
        (Rung::Test, None),
        unseen(&["api", "web-oxlint", "gone"]),
        &BTreeSet::new(),
    );
    assert_eq!(names(&p), ["api"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(p.run[0].reasons, [moved("dist/data.json")]);
    let web = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Lint).expect("rung plan");
    let p = with_unseen(
        &c,
        web,
        (Rung::Lint, None),
        unseen(&["deep-lint", "api-ruff", "web-oxlint"]),
        &BTreeSet::new(),
    );
    assert_eq!(names(&p), ["api-ruff", "web-oxlint"]);
    assert_eq!(
        p.run[1].reasons.len(),
        2,
        "its own reason stays: {:?}",
        p.run[1]
    );
    let kept = for_rung(&c, plan(&c, &["apps/web/a.ts"]), Rung::Test).expect("rung plan");
    let same = with_unseen(
        &c,
        kept.clone(),
        (Rung::Test, None),
        Vec::new(),
        &BTreeSet::new(),
    );
    assert_eq!(same, kept);
}

/// Only the check itself was not green. No file changed for one that follows it.
#[test]
fn a_check_that_was_not_green_is_asked_again_without_its_followers() {
    let c = model().compile();
    let picked = |rung: Rung, by: Unseen| {
        let why = Why::Unseen { by, kept_by: None };
        let unseen = vec![("api".to_owned(), Reason { path: None, why })];
        let nothing = for_rung(&c, plan(&c, &[]), rung).expect("rung plan");
        let p = with_unseen(&c, nothing, (rung, None), unseen, &BTreeSet::new());
        names(&p).join(" ")
    };
    let not_green = Unseen::NotGreen { since_ms: 1 };
    assert_eq!(picked(Rung::Test, not_green), "api");
    assert_eq!(picked(Rung::Lint, not_green), "");
    assert_eq!(picked(Rung::Lint, Unseen::Moved), "api-ruff");
}

/// A part runs by name alone, so what its pass counts selects each target that runs it, once for
/// the same file, and each unit that follows one of them. Named targets narrow all of that.
#[test]
fn an_unseen_file_of_a_part_joins_the_targets_that_run_the_part() {
    let c = model()
        .whole("suite", &["unit", "slow"])
        .whole("quick", &["unit"])
        .unit(
            "suite-tsc",
            Rung::Typecheck,
            SelectionKind::Default,
            &["suite"],
        )
        .compile();
    let moved = |path: &str| Reason {
        path: Some(path.into()),
        why: Why::Unseen {
            by: Unseen::Moved,
            kept_by: None,
        },
    };
    let unseen = || {
        let counts = [("unit", "a.json"), ("slow", "a.json"), ("slow", "b.json")];
        let counts = counts.map(|(part, path)| (part.to_owned(), moved(path)));
        counts.to_vec()
    };
    let joined = |rung: Rung, asked: Option<&[String]>| {
        let nothing = for_rung(&c, plan(&c, &[]), rung).expect("rung plan");
        with_unseen(&c, nothing, (rung, asked), unseen(), &BTreeSet::new())
    };
    let p = joined(Rung::Test, None);
    assert_eq!(names(&p), ["quick", "suite"], "no part beside its whole");
    assert_eq!(p.run[0].reasons, [moved("a.json")]);
    assert_eq!(p.run[1].reasons, [moved("a.json"), moved("b.json")]);
    assert_eq!(names(&joined(Rung::Typecheck, None)), ["suite-tsc"]);
    for name in ["suite", "unit"] {
        let asked = [name.to_owned()];
        assert_eq!(names(&joined(Rung::Test, Some(&asked))), [name]);
    }
}

/// A unit that follows a target counts less than the target does. Where its own record shows no
/// change, what the target counts is no reason to look the unit up, unless a build of the target
/// read the file. A change in the unit's own record is one.
#[test]
fn a_follower_whose_own_record_shows_no_change_is_left_out() {
    let c = model()
        .unit("api-tsc", Rung::Typecheck, SelectionKind::Default, &["api"])
        .unit(
            "next-tsc",
            Rung::Typecheck,
            SelectionKind::Default,
            &["api-tsc"],
        )
        .compile();
    let picked = |counts: &[(&str, Unseen)], settled: &[&str]| {
        let unseen = counts.iter().map(|(name, by)| {
            let why = Why::Unseen {
                by: *by,
                kept_by: None,
            };
            let path = Some("dist/data.json".into());
            ((*name).to_owned(), Reason { path, why })
        });
        let settled = settled.iter().map(|name| (*name).to_owned()).collect();
        let nothing = for_rung(&c, plan(&c, &[]), Rung::Typecheck).expect("rung plan");
        let asked = (Rung::Typecheck, None);
        names(&with_unseen(&c, nothing, asked, unseen.collect(), &settled)).join(" ")
    };
    let ignored = [Unseen::Declared, Unseen::Moved];
    for by in ignored.into_iter().chain([Unseen::Linked, Unseen::Reach]) {
        assert_eq!(picked(&[("api", by)], &[]), "api-tsc next-tsc");
        assert_eq!(picked(&[("api", by)], &["api-tsc"]), "next-tsc");
        assert_eq!(picked(&[("api", by)], &["api-tsc", "next-tsc"]), "");
        assert_eq!(picked(&[("api-tsc", by)], &["next-tsc"]), "api-tsc");
    }
    let built = picked(&[("api", Unseen::Compiled)], &["api-tsc", "next-tsc"]);
    assert_eq!(built, "api-tsc next-tsc");
}
