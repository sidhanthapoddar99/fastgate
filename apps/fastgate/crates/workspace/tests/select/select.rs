//! Selection, one test per step of the algorithm, on small models built in code.

use crate::selection::common::{M, changes, plan, run};
use fastgate_workspace::select::{
    Changes, Fate, Outcome, Place, SelectionKind, Why, explain, full, select,
};

/// The shape of Studio's map in small: docs ignored first, ordered owners, a group that reaches,
/// a group that selects, a covered target and an opt-in one.
fn studio_like() -> M {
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
    let c = studio_like().compile();
    let p = plan(&c, &["apps/service/src/lib.rs"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "service-db"]);
}

#[test]
fn reaches_are_followed_until_nothing_new_is_added() {
    let c = studio_like().compile();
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
    let c = studio_like().compile();
    let p = plan(&c, &["apps/agent-protocol/README.md"]);
    assert_eq!(run(&p), ["service", "service-db", "web"]);
    let p = plan(&c, &["apps/web/README.md"]);
    assert_eq!(p.outcome, Outcome::AllIgnored);
}

#[test]
fn except_lets_a_path_fall_through_to_a_later_rule() {
    let c = studio_like().compile();
    // `**/*.md` except `apps/**`: Markdown in apps/ keeps its owner.
    let p = plan(&c, &["apps/api/notes.md"]);
    assert_eq!(run(&p), ["api", "service-db"]);
    let p = plan(&c, &["docs/guide.md"]);
    assert_eq!(p.outcome, Outcome::AllIgnored);
    assert!(p.run.is_empty());
}

#[test]
fn reads_select_a_target_even_when_the_path_is_ignored() {
    let c = studio_like().compile();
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
    let c = studio_like().compile();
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
    let c = studio_like().compile();
    let p = plan(&c, &["apps/database/migrations/1.sql"]);
    assert_eq!(run(&p), ["service", "service-db"]);
}

#[test]
fn an_unowned_path_runs_every_default_target() {
    let c = studio_like().compile();
    let p = plan(&c, &["apps/service/a.rs", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Unowned);
    assert_eq!(run(&p), ["api", "ctl", "service", "service-db", "web"]);
    for t in &p.run {
        assert_eq!(t.reasons[0].path.as_deref(), Some("mystery.txt"));
        assert_eq!(t.reasons[0].why, Why::Unowned);
    }
    // service keeps the reason its own change gave it, after the fallback's.
    let service = p.run.iter().find(|t| t.name == "service").unwrap();
    assert_eq!(service.reasons.len(), 2);
    assert_eq!(
        service.reasons[1].path.as_deref(),
        Some("apps/service/a.rs")
    );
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
fn a_fallback_keeps_what_the_other_paths_selected_and_covers_it_as_usual() {
    let c = with_an_uncovered_affected_target().compile();
    let p = plan(&c, &["web/a.ts", "covered/b.ts", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Unowned);
    assert_eq!(run(&p), ["api", "web", "web-extra"]);
    let covered: Vec<(&str, &str)> = p
        .covered
        .iter()
        .map(|c| (c.target.name.as_str(), c.by.as_str()))
        .collect();
    assert_eq!(covered, [("web-frontend", "web")]);
    let extra = p.run.iter().find(|t| t.name == "web-extra").unwrap();
    assert_eq!(extra.reasons[0].path.as_deref(), Some("web/a.ts"));
}

#[test]
fn a_path_that_reaches_nothing_falls_back_even_beside_a_path_that_selects() {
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
    assert_eq!(alone.outcome, Outcome::NoTargetReached);
    assert_eq!(
        mixed.outcome,
        Outcome::NoTargetReached,
        "adding a path never narrows the plan"
    );
    assert_eq!(run(&mixed), ["a", "b"]);
    let read_by_opt_in = plan(&c, &["docs/canvas.md", "b/2"]);
    assert_eq!(read_by_opt_in.outcome, Outcome::NoTargetReached);
    assert_eq!(run(&read_by_opt_in), ["a", "b"]);
    // An ignored path that no target reads still selects nothing and changes nothing.
    let docs = plan(&c, &["docs/guide.md", "b/2"]);
    assert_eq!((docs.outcome, run(&docs)), (Outcome::Selected, vec!["b"]));
}

#[test]
fn a_path_outside_the_project_root_runs_every_default_target() {
    let c = studio_like().compile();
    let p = select(
        &c,
        &Changes {
            paths: vec!["apps/service/a.rs".into()],
            outside: vec!["../other/x".into()],
        },
    )
    .unwrap();
    assert_eq!(p.outcome, Outcome::Unowned);
    assert_eq!(p.run.len(), 5);
    assert_eq!(p.run[0].reasons[0].why, Why::OutsideRoot);
    assert_eq!(p.paths.last().unwrap().fate, Fate::OutsideRoot);
}

#[test]
fn every_suite_reaches_every_default_target_through_at_default() {
    let c = studio_like().compile();
    let p = plan(&c, &["scripts/common/lib.sh"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["api", "ctl", "service", "service-db", "web"]);
    let api = &p.run[0].reasons[0].why;
    assert!(matches!(api, Why::Owner { via, .. } if via == &["@default", "api"]));
}

#[test]
fn rules_that_reach_no_target_run_every_default_target() {
    let c = M::new()
        .owner(&["x/**"], "nothing")
        .reaches("nothing", &[])
        .target("a")
        .target("b")
        .compile();
    let p = plan(&c, &["x/1"]);
    assert_eq!(p.outcome, Outcome::NoTargetReached);
    assert_eq!(run(&p), ["a", "b"]);
    let reason = &p.run[0].reasons[0];
    assert_eq!(reason.path.as_deref(), Some("x/1"));
    assert!(
        matches!(&reason.why, Why::NoTargetReached { owner: Some(o), rule } if o == "nothing" && rule.index == 0),
        "{reason:?}"
    );
}

#[test]
fn no_change_is_an_empty_plan_that_says_so() {
    let c = studio_like().compile();
    let p = select(&c, &changes(&[])).unwrap();
    assert_eq!(p.outcome, Outcome::NothingChanged);
    assert!(p.run.is_empty() && p.covered.is_empty());
}

#[test]
fn the_full_run_is_every_default_target() {
    let c = studio_like().compile();
    let p = full(&c).unwrap();
    assert_eq!(p.outcome, Outcome::FullRun);
    assert_eq!(run(&p), ["api", "ctl", "service", "service-db", "web"]);
}

#[test]
fn explain_traces_one_path() {
    let c = studio_like().compile();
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
    let c = studio_like().compile();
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
    let c = studio_like().compile();
    let docs = plan(&c, &["README.md", "docs/guide.md"]);
    assert_eq!(docs.outcome, Outcome::AllIgnored);
    let none = plan(&c, &[]);
    assert_eq!(none.outcome, Outcome::NothingChanged);
    assert!(docs.run.is_empty() && none.run.is_empty());
    assert_eq!(docs.outcome.run_exit(), Some(0));
    assert_eq!(none.outcome.run_exit(), Some(3));
    assert_eq!(plan(&c, &["Cargo.lock"]).outcome.run_exit(), None);
}

#[test]
fn two_owns_matching_one_path_is_an_error() {
    let c = M::new()
        .owns("a", &["src/**"])
        .owns("b", &["src/b/**"])
        .target("a")
        .target("b")
        .compile();
    assert_eq!(run(&plan(&c, &["src/a.rs"])), ["a"]);
    let faults = select(&c, &changes(&["src/b/x.rs"])).unwrap_err();
    assert_eq!(faults[0].code.id, "FG4005");
    assert!(faults[0].cause.contains("`a`") && faults[0].cause.contains("`b`"));
}

#[test]
fn an_explicit_rule_does_not_excuse_an_owns_overlap() {
    let c = M::new()
        .owner(&["src/b/**"], "b")
        .owns("a", &["src/**"])
        .owns("b", &["src/b/**"])
        .owns("c", &["src/b/x.rs"])
        .target("a")
        .target("b")
        .target("c")
        .compile();
    let faults = select(&c, &changes(&["src/b/x.rs"])).unwrap_err();
    assert_eq!(faults[0].code.id, "FG4005");
    assert!(
        faults[0].cause.contains("`a`, `b`, `c`"),
        "{}",
        faults[0].cause
    );
}

#[test]
fn a_fallback_or_full_run_with_no_default_target_cannot_be_checked() {
    let c = M::new()
        .owner(&["web/**"], "web")
        .owner(&["x/**"], "nothing")
        .reaches("nothing", &[])
        .target_with("web", SelectionKind::Affected, &[], &[], &[])
        .compile();
    for paths in [&["mystery.txt"][..], &["x/a"][..]] {
        let faults = select(&c, &changes(paths)).unwrap_err();
        assert_eq!(faults[0].code.id, "FG4020", "{paths:?}");
        assert_eq!(faults[0].exit_code(), 3);
        assert!(faults[0].cause.contains(paths[0]), "{}", faults[0].cause);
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
fn explaining_a_path_outside_the_root_runs_every_default_target() {
    let c = studio_like().compile();
    let p = explain(&c, &Place::of("../sibling/README.md").unwrap()).unwrap();
    assert_eq!(p.outcome, Outcome::Unowned);
    assert_eq!(p.paths[0].fate, Fate::OutsideRoot);
    assert_eq!(p.run.len(), 5);
}
