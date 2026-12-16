//! Per-layer join rule tests covering all eight rows of the precedence table and `explain_target`.

use crate::config::common::*;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{OptLevel, RunKind};
use std::num::NonZeroU32;
use std::time::Duration;

const RUST_AND_GO_AND_CMD: &str = "\
[boundary.lane]
paths=['**']
[target.api]
boundary = 'lane'
runner = \"rust\"
packages = [\"api\"]

[target.go-api]
boundary = 'lane'
runner = \"go\"

[target.web]
boundary = 'lane'
runner = \"command\"
command = [\"true\"]
";

fn rust_threads(loaded: &fastgate_workspace::config::Loaded, target: &str) -> Option<u32> {
    let RunKind::Rust(r) = &loaded.config.runs[target].kind else {
        panic!("expected rust target {target}");
    };
    r.threads.map(NonZeroU32::get)
}

fn go_threads(loaded: &fastgate_workspace::config::Loaded, target: &str) -> Option<u32> {
    let RunKind::Go(g) = &loaded.config.runs[target].kind else {
        panic!("expected go target {target}");
    };
    g.threads.map(NonZeroU32::get)
}

fn cmd_threads(loaded: &fastgate_workspace::config::Loaded, target: &str) -> Option<u32> {
    let RunKind::Command { threads, .. } = &loaded.config.runs[target].kind else {
        panic!("expected command target {target}");
    };
    threads.map(NonZeroU32::get)
}

#[test]
fn row_1_narrower_table_in_same_file_wins() {
    let project = format!("[test]\nthreads = 8\n[rust.test]\nthreads = 4\n{RUST_AND_GO_AND_CMD}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_threads(&l, "api"), Some(4));
    assert_eq!(go_threads(&l, "go-api"), Some(8));
    assert_eq!(cmd_threads(&l, "web"), None);

    let e = explain_target(&l, "api", "rust.test.threads").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!(4)));
    assert_eq!(e.losers.len(), 1);
    assert_eq!(e.losers[0].place.value, serde_json::json!(8));
    assert!(e.losers[0].reason.contains("narrower"));
}

#[test]
fn row_2_higher_file_wins_even_through_wider_table() {
    let project = format!("[rust.test]\nthreads = 8\n{RUST_AND_GO_AND_CMD}");
    let local = "[test]\nthreads = 4\n";
    let s = Setup::new(
        &[("fastgate.toml", &project), ("fastgate.local.toml", local)],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_threads(&l, "api"), Some(4));

    let e = explain_target(&l, "api", "rust.test.threads").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!(4)));
    assert_eq!(
        e.winner.as_ref().and_then(|w| w.table.as_deref()),
        Some("[test] threads")
    );
    assert_eq!(e.losers.len(), 1);
    assert_eq!(
        e.losers[0].place.table.as_deref(),
        Some("[rust.test] threads")
    );
    assert_eq!(
        e.losers[0].reason,
        "a higher file wins, even through a wider table"
    );
    assert!(e.in_pass_key);
    assert!(!e.in_group_key);
}

#[test]
fn row_3_named_target_in_project_beats_wide_table_in_local() {
    let project = "\
[boundary.lane]
paths=['**']
[target.api]
boundary = 'lane'
runner = \"rust\"
packages = [\"api\"]
threads = 2
";
    let local = "[rust.test]\nthreads = 8\n";
    let s = Setup::new(
        &[("fastgate.toml", project), ("fastgate.local.toml", local)],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_threads(&l, "api"), Some(2));

    let e = explain_target(&l, "api", "rust.test.threads").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!(2)));
    assert_eq!(
        e.winner.as_ref().and_then(|w| w.table.as_deref()),
        Some("[target.api] threads")
    );
    assert_eq!(e.losers.len(), 1);
    assert!(e.losers[0].reason.contains("target"));
}

#[test]
fn row_4_higher_file_naming_target_beats_lower_file_naming_target() {
    let project = "\
[boundary.lane]
paths=['**']
[target.api]
boundary = 'lane'
runner = \"rust\"
packages = [\"api\"]
threads = 2
";
    let local = "[target.api]\nthreads = 6\n";
    let s = Setup::new(
        &[("fastgate.toml", project), ("fastgate.local.toml", local)],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_threads(&l, "api"), Some(6));

    let e = explain_target(&l, "api", "threads").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!(6)));
    assert_eq!(e.losers.len(), 1);
    assert_eq!(e.losers[0].place.value, serde_json::json!(2));
}

#[test]
fn row_5_project_value_wins_and_clears_lower_override() {
    let global = "[rust.test.profile]\nopt-level = 0\ndebug = 0\n";
    let project = format!("[rust.test.profile]\nopt-level = \"project\"\n{RUST_AND_GO_AND_CMD}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("loads");
    let prof = rust_profile(&l, "api");
    assert_eq!(prof.opt_level, None);
    assert!(prof.debug.is_some());

    let e = explain_target(&l, "api", "rust.test.profile.opt-level").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!("project")));
    assert_eq!(e.losers.len(), 1);
    assert_eq!(e.losers[0].place.value, serde_json::json!(0));
    assert!(e.in_pass_key);
    assert!(e.in_group_key);
}

#[test]
fn row_6_local_value_overrides_project_sentinel() {
    let global = "[rust.test.profile]\nopt-level = 0\n";
    let project = format!("[rust.test.profile]\nopt-level = \"project\"\n{RUST_AND_GO_AND_CMD}");
    let local = "[rust.test.profile]\nopt-level = 1\n";
    let s = Setup::new(
        &[("fastgate.toml", &project), ("fastgate.local.toml", local)],
        &[("fastgate.toml", global)],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_profile(&l, "api").opt_level, Some(OptLevel::Level(1)));

    let e = explain_target(&l, "api", "rust.test.profile.opt-level").expect("explains");
    assert_eq!(e.value, Some(serde_json::json!(1)));
    assert_eq!(e.losers.len(), 2);
}

#[test]
fn row_7_project_wide_budget_beats_global_narrow_and_flag_beats_all() {
    let global = "[rust.test]\nbudget = \"10s\"\n";
    let project = format!("[test]\nbudget = \"45s\"\n{RUST_AND_GO_AND_CMD}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(l.config.runs["api"].budget, Some(Duration::from_secs(45)));
    assert_eq!(
        l.config.runs["go-api"].budget,
        Some(Duration::from_secs(45))
    );

    // Flag `--budget` sits above project `[rust.test] budget`.
    let project_narrow = format!("[rust.test]\nbudget = \"45s\"\n{RUST_AND_GO_AND_CMD}");
    let s2 = Setup::new(&[("fastgate.toml", &project_narrow)], &[]);
    let l2 = s2.load(&[], &[("test.budget", "5s")]).expect("loads");
    assert_eq!(l2.config.runs["api"].budget, Some(Duration::from_secs(5)));
}

#[test]
fn row_8_language_table_splits_rust_go_and_never_applies_to_command() {
    let project = format!(
        "[test]\nthreads = 4\n[rust]\nthreads = 6\n[go]\nthreads = 2\n{RUST_AND_GO_AND_CMD}"
    );
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(rust_threads(&l, "api"), Some(6));
    assert_eq!(go_threads(&l, "go-api"), Some(2));
    assert_eq!(cmd_threads(&l, "web"), None);

    let not_app = explain_target(&l, "web", "rust.test.threads").expect("explains");
    assert!(!not_app.applies);
    assert!(
        not_app
            .not_applicable_reason
            .as_deref()
            .is_some_and(|r| r.contains("command")),
        "{not_app:?}"
    );
    let not_app_wide = explain_target(&l, "web", "test.threads").expect("explains");
    assert!(!not_app_wide.applies);
}

#[test]
fn a_named_target_explains_the_boundary_and_wide_settings_it_overrides() {
    let project = "[boundary.lib]\npaths=['lib/**']\nrunner='go'\nthreads=3\n[target.api]\nboundary='lib'\nthreads=2\n";
    let local = "[go.test]\nthreads=6\n[boundary.lib]\nthreads=5\n";
    let setup = Setup::new(
        &[("fastgate.toml", project), ("fastgate.local.toml", local)],
        &[],
    );
    let loaded = setup.load(&[], &[]).expect("valid overrides");
    assert_eq!(go_threads(&loaded, "api"), Some(2));
    let explanation = explain_target(&loaded, "api", "threads").expect("threads");
    let places = explanation
        .losers
        .iter()
        .map(|item| {
            (
                item.place.table.as_deref().unwrap(),
                item.place.value.as_u64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        places,
        [
            ("[boundary.lib] threads", 5),
            ("[boundary.lib] threads", 3),
            ("[go.test] threads", 6)
        ]
    );
}
