//! Selection, one test per step of the algorithm, on small models built in code.

use crate::selection::common::{M, changes, plan, run};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::select::{
    Changes, Fate, Outcome, Place, SelectionKind, Why, deciding_rules, explain, full, select,
};

/// The shape of a large monorepo's map in small: boundaries that use each other, one inside another,
/// a target that only changes select and one that runs only by name.
fn harbor_like() -> M {
    M::new()
        .boundary(
            "rust-files",
            &["Cargo.toml", "Cargo.lock"],
            &["ctl", "service-files"],
        )
        .boundary(
            "layout-files",
            &["apps/web/src/layout/**"],
            &["web-frontend"],
        )
        .boundary("web-files", &["apps/web/**"], &["web"])
        .boundary("api-files", &["apps/api/**"], &["api", "store-files"])
        .boundary(
            "protocol-files",
            &["apps/agent-protocol/**"],
            &["service-files", "web-files"],
        )
        .boundary(
            "service-files",
            &["apps/service/**"],
            &["service", "store-files"],
        )
        .boundary("store-files", &["apps/store/**"], &["store"])
        .boundary("tool-files", &["scripts/**", "docs/**"], &["tools"])
        .boundary(
            "database-files",
            &["apps/database/**"],
            &["canvas", "service-files"],
        )
        .target("web")
        .target("api")
        .target("service")
        .target("store")
        .target("tools")
        .target_with(
            "ctl",
            SelectionKind::Default,
            &["apps/*/package.json", "docs/ctl.md"],
        )
        .target_with("web-frontend", SelectionKind::Affected, &[])
        .target_with("canvas", SelectionKind::OptIn, &[])
}

#[test]
fn a_boundary_selects_its_targets_and_those_of_each_boundary_that_uses_it() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/service/src/lib.rs"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "store"]);
}

/// The key of a target asks the boundaries this way round, so both must give the same answer.
#[test]
fn the_rules_that_lead_to_a_target_are_the_ones_that_select_it() {
    let c = harbor_like().compile();
    let mut selected = 0;
    for path in [
        "Cargo.lock",
        "README.md",
        "apps/agent-protocol/src/lib.rs",
        "apps/api/notes.md",
        "apps/api/src/main.rs",
        "apps/database/schema.sql",
        "apps/service/src/lib.rs",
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
        // Only a full look at the names tells that a boundary leads to an opt-in target.
        assert_eq!(led.contains(&"canvas"), path.contains("database"), "{path}");
        led.retain(|target| *target != "canvas");
        assert_eq!(led, run(&plan(&c, &[path])), "{path}");
        selected += led.len();
    }
    assert!(selected > 0);
}

#[test]
fn users_are_followed_until_nothing_new_is_added() {
    let c = harbor_like().compile();
    let p = plan(&c, &["Cargo.lock"]);
    assert_eq!(run(&p), ["ctl", "service", "store"]);
    let store = p.run.iter().find(|t| t.name == "store").unwrap();
    match &store.reasons[0].why {
        Why::Owner { owner, via, rule } => {
            assert_eq!(owner, "rust-files");
            assert_eq!(via, &["service-files", "store-files", "store"]);
            assert_eq!(rule.index, 0);
            assert_eq!(rule.pattern.glob, "Cargo.lock");
        }
        other => panic!("unexpected reason {other:?}"),
    }
}

#[test]
fn reads_select_a_target_even_when_the_path_is_ignored() {
    let c = harbor_like().compile();
    let p = plan(&c, &["docs/ctl.md"]);
    assert!(matches!(&p.paths[0].fate, Fate::Ignored { .. }));
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["ctl"]);
    assert!(matches!(p.run[0].reasons[0].why, Why::Reads { .. }));
    let p = plan(&c, &["apps/api/package.json"]);
    assert_eq!(run(&p), ["api", "ctl", "store"]);
}

#[test]
fn a_line_of_fastignore_takes_a_document_back() {
    let path = "apps/api/notes.md";
    let kept = harbor_like().ignore(&["!notes.md"]).compile();
    assert_eq!(run(&plan(&kept, &[path])), ["api", "store"]);
    let left_out = plan(&harbor_like().compile(), &[path]);
    assert_eq!(left_out.outcome, Outcome::AllIgnored);
    assert!(left_out.run.is_empty());
}

#[test]
fn opt_in_targets_are_never_selected_by_changes() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/database/migrations/1.sql"]);
    assert_eq!(run(&p), ["service", "store"]);
}

#[test]
fn an_unowned_edit_has_no_effect_on_a_second_change() {
    let c = harbor_like().compile();
    let p = plan(&c, &["apps/service/a.rs", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["service", "store"]);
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

#[test]
fn an_unknown_path_adds_no_default_target_beside_an_affected_one() {
    let c = M::new()
        .boundary("extra-files", &["web/**"], &["web-extra"])
        .boundary("api-files", &["api/**"], &["api"])
        .target("api")
        .target_with("web-extra", SelectionKind::Affected, &[])
        .compile();
    let p = plan(&c, &["web/a.ts", "mystery.txt"]);
    assert_eq!(p.outcome, Outcome::Selected);
    assert_eq!(run(&p), ["web-extra"]);
}

#[test]
fn a_path_that_reaches_nothing_adds_no_extra_targets() {
    let c = M::new()
        .boundary("empty-files", &["x/**"], &[])
        .boundary("b-files", &["b/**", "gen/**"], &["b"])
        .ignore(&["gen/**"])
        .target("a")
        .target("b")
        .target_with("canvas", SelectionKind::OptIn, &["gen/canvas.json"])
        .compile();
    let alone = plan(&c, &["x/1"]);
    let mixed = plan(&c, &["x/1", "b/2"]);
    assert_eq!(alone.outcome, Outcome::AllIgnored);
    assert!(alone.run.is_empty());
    assert_eq!(run(&mixed), ["b"]);
    let opt_in = plan(&c, &["gen/canvas.json", "b/2"]);
    assert_eq!(run(&opt_in), ["b"]);
    // An ignored path that no target reads still selects nothing and changes nothing.
    let made = plan(&c, &["gen/other.json", "b/2"]);
    assert_eq!((made.outcome, run(&made)), (Outcome::Selected, vec!["b"]));
    assert!(plan(&c, &["gen/other.json"]).run.is_empty());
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
    assert_eq!(run(&p), ["service", "store"]);
    assert_eq!(p.paths.last().unwrap().fate, Fate::OutsideRoot);
}

#[test]
fn the_full_run_is_every_default_target() {
    let c = harbor_like().compile();
    let p = full(&c).unwrap();
    assert_eq!(p.outcome, Outcome::FullRun);
    assert_eq!(run(&p), ["api", "ctl", "service", "store", "tools", "web"]);
}

#[test]
fn explain_traces_one_path() {
    let c = harbor_like().compile();
    let p = explain(&c, &Place::of("apps/api/package.json").unwrap()).unwrap();
    assert_eq!(p.paths.len(), 1);
    let t = &p.paths[0];
    assert!(
        matches!(&t.fate, Fate::Owned { owner, rule } if owner == "api-files" && rule.index == 3)
    );
    assert!(t.also_owned.is_empty());
    assert_eq!(t.readers.len(), 1);
    assert_eq!(t.readers[0].0, "ctl");
    assert_eq!(t.readers[0].1.glob, "apps/*/package.json");
}

#[test]
fn explain_names_every_boundary_that_has_the_path() {
    let c = harbor_like().compile();
    let p = explain(&c, &Place::of("apps/web/src/layout/nav.tsx").unwrap()).unwrap();
    let t = &p.paths[0];
    assert!(matches!(&t.fate, Fate::Owned { owner, .. } if owner == "layout-files"));
    let others = t.also_owned.iter();
    let others: Vec<_> = others
        .map(|(rule, owner)| (rule.index, rule.pattern.glob.as_str(), owner.as_str()))
        .collect();
    assert_eq!(others, [(2, "apps/web/**", "web-files")]);
    assert_eq!(run(&p), ["web", "web-frontend"]);
}

#[test]
fn a_docs_only_change_and_an_empty_change_differ() {
    let c = harbor_like().compile();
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
fn overlapping_boundaries_select_both_owners() {
    let c = M::new()
        .boundary("a-files", &["src/**"], &["a"])
        .boundary("b-files", &["src/b/**"], &["b"])
        .target("a")
        .target("b")
        .compile();
    assert_eq!(run(&plan(&c, &["src/a.rs"])), ["a"]);
    assert_eq!(run(&plan(&c, &["src/b/x.rs"])), ["a", "b"]);
}

#[test]
fn only_a_full_run_needs_a_default_target() {
    let c = M::new()
        .boundary("web-files", &["web/**"], &["web"])
        .boundary("empty-files", &["x/**"], &[])
        .target_with("web", SelectionKind::Affected, &[])
        .compile();
    for paths in [&["mystery.txt"][..], &["x/a"][..]] {
        assert!(select(&c, &changes(paths)).unwrap().run.is_empty());
    }
    assert_eq!(full(&c).unwrap_err().code.id, "FG4020");
    // A change that reaches the affected target still plans it.
    assert_eq!(run(&plan(&c, &["web/a.ts"])), ["web"]);
}

#[test]
fn a_long_chain_of_users_keeps_the_shortest_chain_without_quadratic_cost() {
    const N: usize = 5_000;
    // A shortcut from the first one, so the shortest chain is two steps long.
    let mut m = M::new().boundary("g0", &["x/**"], &["g1", "g4999"]);
    for i in 1..N {
        let next = if i + 1 == N {
            "t".to_string()
        } else {
            format!("g{}", i + 1)
        };
        m = m.reaches(&format!("g{i}"), &[&next]);
    }
    let c = m.target("t").compile();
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
