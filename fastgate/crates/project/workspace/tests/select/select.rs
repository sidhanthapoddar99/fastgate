//! Selection, one test per step of the algorithm, on small models built in code.

use crate::selection::common::{M, changes, plan, run};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::select::{
    Changes, Fate, Outcome, Place, SelectionKind, Why, deciding_rules, explain, full, select,
};
use std::collections::BTreeSet;

/// The shape of a large monorepo's map in small: docs ignored first, ordered owners, a group that reaches,
/// a group that selects, a covered target and an opt-in one.
fn harbor_like() -> M {
    M::new()
        .owner(&["apps/agent-protocol/README.md"], "agent-protocol")
        .ignore(&["**/README.md", "**/AGENTS.md"], &[])
        .ignore(&["**/*.md"], &["apps/**"])
        .owner(&["Cargo.toml", "Cargo.lock"], "rust-workspace")
        .owner(&["apps/web/src/layout/**"], "web-editor")
        .owner(&["apps/web/**"], "web")
        .owner(&["apps/api/**"], "api")
        .owner(&["apps/agent-protocol/**"], "agent-protocol")
        .owner(&["apps/service/**"], "service")
        .owner(&["scripts/common/**"], "every-suite")
        .reaches("rust-workspace", &["service", "ctl"])
        .reaches("agent-protocol", &["service", "web"])
        .reaches("every-suite", &["@default"])
        .selects("web-editor", &["web-frontend", "web", "typecheck-only"])
        .reaches("typecheck-only", &[])
        .target("web")
        .reaching("api", &["service-db"])
        .reaching("service", &["service-db"])
        .target("service-db")
        .target_with(
            "ctl",
            SelectionKind::Default,
            &[],
            &["apps/*/package.json", "docs/ctl.md"],
            &[],
        )
        .target_with("web-frontend", SelectionKind::Affected, &[], &[], &["web"])
        .target_with("canvas", SelectionKind::OptIn, &[], &[], &[])
        .reaches("database", &["service", "canvas"])
        .owner(&["apps/database/**"], "database")
}

#[test]
fn an_owner_and_everything_it_reaches_are_selected() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/service/src/lib.rs"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "service-db"]);
}

/// The key of a target asks the rules this way round, so both must give the same answer.
#[test]
fn the_rules_that_lead_to_a_target_are_the_ones_that_select_it() {
    let c = harbor_like().compile();
    let mut selected = 0;
    for path in [
        "Cargo.lock",
        "README.md",
        "apps/agent-protocol/README.md",
        "apps/api/notes.md",
        "apps/database/schema.sql",
        "apps/service/src/lib.rs",
        "apps/web/README.md",
        "apps/web/src/layout/grid.ts",
        "apps/web/src/main.ts",
        "scripts/common/env.sh",
        "unowned.txt",
    ] {
        let deciding = deciding_rules(&c, path, Tracking::Tracked);
        let led = c.model().targets.keys().filter(|target| {
            let rules = &c.leads().to(target).unwrap().rules;
            deciding.iter().any(|rule| rules.contains(rule))
        });
        let mut led: Vec<_> = led.map(String::as_str).collect();
        // Only a full look at the names tells that a rule leads to an opt-in target.
        assert_eq!(led.contains(&"canvas"), path.contains("database"), "{path}");
        led.retain(|target| *target != "canvas");
        let plan = plan(&c, &[path]);
        // A target that another one runs for is selected too.
        let covered = plan
            .covered
            .iter()
            .map(|covered| covered.target.name.as_str());
        let chosen: BTreeSet<_> = plan.run_names().chain(covered).collect();
        assert_eq!(led, chosen.into_iter().collect::<Vec<_>>(), "{path}");
        selected += led.len();
    }
    assert!(selected > 0);
}

#[test]
fn reaches_are_followed_until_nothing_new_is_added() {
    let c = harbor_like().compile();
    let p = plan(&c, &["Cargo.lock"]);
    assert_eq!(run(&p), ["ctl", "service", "service-db"]);
    let db = &p
        .run
        .iter()
        .find(|t| t.name == "service-db")
        .unwrap()
        .reasons[0];
    match &db.why {
        Why::Owner { owner, via, rule } => {
            assert_eq!(owner, "rust-workspace");
            assert_eq!(via, &["service", "service-db"]);
            assert_eq!(rule.index, 3);
            assert_eq!(rule.pattern.glob, "Cargo.lock");
        }
        other => panic!("unexpected reason {other:?}"),
    }
}

#[test]
fn the_first_matching_rule_wins() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/agent-protocol/README.md"]);
    assert_eq!(run(&p), ["service", "service-db", "web"]);
    let p = plan(&c, &["apps/web/README.md"]);
    assert_eq!(p.outcome, Outcome::AllIgnored);
}

#[test]
fn except_lets_a_path_fall_through_to_a_later_rule() {
    let c = harbor_like().compile();
    // `**/*.md` except `apps/**`: Markdown in apps/ keeps its owner.
    let p = plan(&c, &["apps/api/notes.md"]);
    assert_eq!(run(&p), ["api", "service-db"]);
    let p = plan(&c, &["docs/guide.md"]);
    assert_eq!(p.outcome, Outcome::AllIgnored);
    assert!(p.run.is_empty());
}

#[test]
fn reads_select_a_target_even_when_the_path_is_ignored() {
    let c = harbor_like().compile();
    let p = plan(&c, &["docs/ctl.md"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["ctl"]);
    assert!(matches!(p.run[0].reasons[0].why, Why::Reads { .. }));
    let p = plan(&c, &["apps/api/package.json"]);
    assert_eq!(run(&p), ["api", "ctl", "service-db"]);
}

#[test]
fn a_selects_group_picks_targets_without_following_them() {
    let c = M::new()
        .owner(&["web/layout/**"], "editor")
        .selects("editor", &["web"])
        .reaching("web", &["other"])
        .target("other")
        .compile();
    let p = plan(&c, &["web/layout/a.tsx"]);
    assert_eq!(run(&p), ["web"]);
    assert!(
        matches!(&p.run[0].reasons[0].why, Why::Selects { owner, via, .. } if owner == "editor" && via == &["web"])
    );
}

#[test]
fn a_selects_group_reached_through_reaches_still_picks_directly() {
    let c = M::new()
        .owner(&["x/**"], "outer")
        .reaches("outer", &["inner"])
        .selects("inner", &["web"])
        .reaching("web", &["other"])
        .target("other")
        .compile();
    assert_eq!(run(&plan(&c, &["x/a"])), ["web"]);
}

#[test]
fn a_covered_target_is_kept_with_its_reasons_but_not_run() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/web/src/layout/nav.tsx"]);
    assert_eq!(run(&p), ["web"]);
    assert_eq!(p.covered.len(), 1);
    assert_eq!(p.covered[0].target.name, "web-frontend");
    assert_eq!(p.covered[0].by, "web");
    assert!(!p.covered[0].target.reasons.is_empty());
}

#[test]
fn a_cover_counts_only_when_the_covering_target_runs() {
    let c = M::new()
        .owner(&["x/**"], "all")
        .reaches("all", &["a", "b", "c"])
        .target_with("a", SelectionKind::Default, &[], &[], &["b"])
        .target_with("b", SelectionKind::Default, &[], &[], &["c"])
        .target("c")
        .compile();
    let p = plan(&c, &["x/1"]);
    // c runs and covers b; b does not run, so it covers nothing, and a runs.
    assert_eq!(run(&p), ["a", "c"]);
    assert_eq!(p.covered[0].target.name, "b");
}

#[test]
fn opt_in_targets_are_never_selected_by_changes() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/database/migrations/1.sql"]);
    assert_eq!(run(&p), ["service", "service-db"]);
}

#[test]
fn an_unowned_edit_has_no_effect_on_a_second_change() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/service/a.rs", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "service-db"]);
    for target in p.run {
        assert!(
            target
                .reasons
                .iter()
                .all(|r| r.path.as_deref() == Some("apps/service/a.rs"))
        );
    }
    assert!(plan(&c, &["mystery.txt"]).run.is_empty());
}

/// An affected target no default target covers, beside two default targets.
fn with_an_uncovered_affected_target() -> M {
    M::new()
        .owner(&["web/**"], "web-extra")
        .owner(&["api/**"], "api")
        .owner(&["covered/**"], "web-frontend")
        .target("api")
        .target("web")
        .target_with("web-extra", SelectionKind::Affected, &[], &[], &[])
        .target_with("web-frontend", SelectionKind::Affected, &[], &[], &["web"])
}

#[test]
fn an_unknown_path_never_adds_a_covering_target() {
    let c = with_an_uncovered_affected_target().compile();
    let p = plan(&c, &["web/a.ts", "covered/b.ts", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["web-extra", "web-frontend"]);
    assert!(p.covered.is_empty());
}

#[test]
fn a_path_that_reaches_nothing_adds_no_extra_targets() {
    let c = M::new()
        .owner(&["x/**"], "nothing")
        .reaches("nothing", &[])
        .owner(&["b/**"], "b")
        .ignore(&["docs/**"], &[])
        .target("a")
        .target("b")
        .target_with(
            "canvas",
            SelectionKind::OptIn,
            &[],
            &["docs/canvas.md"],
            &[],
        )
        .compile();
    let alone = plan(&c, &["x/1"]);
    let mixed = plan(&c, &["x/1", "b/2"]);
    assert_eq!(alone.outcome, Outcome::AllIgnored);
    assert!(alone.run.is_empty());
    assert_eq!(run(&mixed), ["b"]);
    let opt_in = plan(&c, &["docs/canvas.md", "b/2"]);
    assert_eq!(run(&opt_in), ["b"]);
    // An ignored path that no target reads still selects nothing and changes nothing.
    let docs = plan(&c, &["docs/guide.md", "b/2"]);
    assert_eq!((docs.outcome, run(&docs)), (Outcome::Selected, vec!["b"]));
}

#[test]
fn a_path_outside_the_project_root_adds_no_targets() {
    let c = harbor_like().compile();
    let p = select(
        &c,
        &Changes {
            paths: vec!["apps/service/a.rs".into()],
            outside: vec!["../other/x".into()],
            ..Changes::default()
        },
    )
    .unwrap();
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "service-db"]);
    assert_eq!(p.paths.last().unwrap().fate, Fate::OutsideRoot);
}

#[test]
fn every_suite_reaches_every_default_target_through_at_default() {
    let c = harbor_like().compile();
    let p = plan(&c, &["scripts/common/lib.sh"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["api", "ctl", "service", "service-db", "web"]);
    let api = &p.run[0].reasons[0].why;
    assert!(matches!(api, Why::Owner { via, .. } if via == &["@default", "api"]));
}

#[test]
fn the_full_run_is_every_default_target() {
    let c = harbor_like().compile();
    let p = full(&c).unwrap();
    assert_eq!(p.outcome, Outcome::FullRun);
    assert_eq!(run(&p), ["api", "ctl", "service", "service-db", "web"]);
}

#[test]
fn explain_traces_one_path() {
    let c = harbor_like().compile();
    let p = explain(&c, &Place::of("apps/api/package.json").unwrap()).unwrap();
    assert_eq!(p.paths.len(), 1);
    let t = &p.paths[0];
    assert!(matches!(&t.fate, Fate::Owned { owner, rule } if owner == "api" && rule.index == 6));
    assert_eq!(t.readers.len(), 1);
    assert_eq!(t.readers[0].0, "ctl");
    assert_eq!(t.readers[0].1.glob, "apps/*/package.json");
    assert!(t.shadowed.is_empty());
}

#[test]
fn explain_names_the_rules_a_path_matched_but_lost() {
    let c = harbor_like().compile();
    let p = explain(&c, &Place::of("apps/web/src/layout/nav.tsx").unwrap()).unwrap();
    let t = &p.paths[0];
    assert!(matches!(&t.fate, Fate::Owned { owner, .. } if owner == "web-editor"));
    let lost: Vec<_> = t
        .shadowed
        .iter()
        .map(|r| (r.index, r.pattern.glob.as_str()))
        .collect();
    assert_eq!(lost, [(5, "apps/web/**")]);
}

#[test]
fn a_docs_only_change_and_an_empty_change_differ() {
    let c = harbor_like().compile();
    let docs = plan(&c, &["README.md", "docs/guide.md"]);
    assert_eq!(docs.outcome, Outcome::AllIgnored);
    let none = plan(&c, &[]);
    assert_eq!(none.outcome, Outcome::NothingChanged);
    assert!(docs.run.is_empty() && none.run.is_empty() && none.covered.is_empty());
    assert_eq!(docs.outcome.run_exit(), Some(0));
    assert_eq!(none.outcome.run_exit(), Some(3));
    assert_eq!(plan(&c, &["Cargo.lock"]).outcome.run_exit(), None);
}

#[test]
fn overlapping_boundaries_select_both_owners() {
    let c = M::new()
        .boundary("a", &["src/**"])
        .boundary("b", &["src/b/**"])
        .target("a")
        .target("b")
        .compile();
    assert_eq!(run(&plan(&c, &["src/a.rs"])), ["a"]);
    assert_eq!(run(&plan(&c, &["src/b/x.rs"])), ["a", "b"]);
}

#[test]
fn overlapping_boundaries_still_count_beside_an_explicit_rule() {
    let c = M::new()
        .owner(&["src/b/**"], "b")
        .boundary("a", &["src/**"])
        .boundary("b", &["src/b/**"])
        .boundary("c", &["src/b/x.rs"])
        .target("a")
        .target("b")
        .target("c")
        .compile();
    assert_eq!(run(&plan(&c, &["src/b/x.rs"])), ["a", "b", "c"]);
}

#[test]
fn only_a_full_run_needs_a_default_target() {
    let c = M::new()
        .owner(&["web/**"], "web")
        .owner(&["x/**"], "nothing")
        .reaches("nothing", &[])
        .target_with("web", SelectionKind::Affected, &[], &[], &[])
        .compile();
    for paths in [&["mystery.txt"][..], &["x/a"][..]] {
        assert!(select(&c, &changes(paths)).unwrap().run.is_empty());
    }
    assert_eq!(full(&c).unwrap_err().code.id, "FG4020");
    // A change that reaches the affected target still plans it.
    assert_eq!(run(&plan(&c, &["web/a.ts"])), ["web"]);
}

#[test]
fn a_long_chain_of_groups_keeps_the_shortest_chain_without_quadratic_cost() {
    const N: usize = 5_000;
    let mut m = M::new().owner(&["x/**"], "g0");
    for i in 0..N {
        let next = if i + 1 == N {
            "t".to_string()
        } else {
            format!("g{}", i + 1)
        };
        m = m.reaches(&format!("g{i}"), &[&next]);
    }
    // A shortcut from the owner, so the shortest chain is two steps long.
    m = m.reaches("g0", &["g1", "g4999"]).target("t");
    let c = m.compile();
    let start = std::time::Instant::now();
    let p = plan(&c, &["x/a"]);
    let took = start.elapsed();
    assert_eq!(run(&p), ["t"]);
    assert!(
        matches!(&p.run[0].reasons[0].why, Why::Owner { via, .. } if via == &["g4999", "t"]),
        "{:?}",
        p.run[0].reasons[0]
    );
    // One predecessor per name is linear; a chain copied at every name was ~12.5 million steps.
    assert!(took.as_millis() < 1_000, "took {took:?}");
}

#[test]
fn a_path_is_placed_against_the_project_root_by_its_text() {
    let inside = |p: &str| Some(Place::Inside(p.to_string()));
    let outside = |p: &str| Some(Place::Outside(p.to_string()));
    assert_eq!(Place::of("./a/../b/c.rs"), inside("b/c.rs"));
    assert_eq!(
        Place::of("../sibling/README.md"),
        outside("../sibling/README.md")
    );
    assert_eq!(Place::of("a/../../x"), outside("../x"));
    assert_eq!(Place::of("/abs/x"), None);
    assert_eq!(Place::of("a/.."), None);
}

#[test]
fn explaining_a_path_outside_the_root_leaves_the_plan_empty() {
    let c = harbor_like().compile();
    let p = explain(&c, &Place::of("../sibling/README.md").unwrap()).unwrap();
    assert_eq!(p.outcome, Outcome::AllIgnored);
    assert_eq!(p.paths[0].fate, Fate::OutsideRoot);
    assert!(p.run.is_empty());
}
