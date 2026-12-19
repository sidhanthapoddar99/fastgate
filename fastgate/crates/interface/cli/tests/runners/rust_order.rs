//! Dispatch from keyed history through the built-in Rust runner's real scheduler.

use super::rust::project;
use crate::common::{self, Sample, fixture};
use fastgate_analytics::Store;
use fastgate_analytics::timings::{CaseRow, Completion, RunRow, TargetRow, record};
use fastgate_store::{Home, Located, Source};
use serde_json::Value;
use std::{fs, time::Duration};

const SOURCE: &str = r#"
fn mark(case: &str) {
    use std::io::Write;
    let mut trace = std::fs::OpenOptions::new().create(true).append(true).open("trace").unwrap();
    writeln!(trace, "{case}").unwrap();
}
#[test] fn a_unseen() { mark("project"); }
#[test] fn b_tied() { mark("tied-1"); }
#[test] fn c_recovered() { mark("recovered"); }
#[test] fn d_unknown() { mark("unknown"); }
#[test] fn e_tied() { mark("tied-2"); }
#[test] fn x_slow() { mark("slow"); }
#[test] #[ignore] fn ignored() { mark("ignored"); }
mod seeded {
    #[test] fn sibling() { super::mark("sibling"); }
    #[test] fn z_failed_only() {
        super::mark("failed-first");
        assert!(std::env::var_os("FIXTURE_RED").is_none(), "planted failure");
    }
}
"#;

fn sample(part: bool) -> (Sample, Home, &'static str) {
    let sample = project(SOURCE);
    let root = sample.dir.path();
    let config = "[project]\nid = 'rust-order-fixture'\n\
                  [target.rust]\nrunner = 'rust'\nselection = 'opt-in'\nlib = true\nthreads = 1\n";
    let parts = "[target.suite]\nrunner = 'parts'\nparts = ['rust']\n";
    crate::common::write_project(root.join("fastgate.toml"), format!("{config}{parts}")).unwrap();
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    let target = if part { "suite" } else { "rust" };
    seed(&home, target, part);
    (sample, home, target)
}

fn seed(home: &Home, target: &str, part: bool) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut store = Store::open(home).unwrap();
    let keys = home.case_keys().unwrap();
    let attempts: &[&[(&str, &str, u64)]] = &[
        &[
            ("seeded::z_failed_only", "failed", 1),
            ("c_recovered", "failed", 1),
            ("b_tied", "passed", 40),
            ("e_tied", "passed", 40),
            ("x_slow", "passed", 100),
        ],
        &[("c_recovered", "passed", 10), ("x_slow", "passed", 1)],
        &[("seeded::z_failed_only", "unjudged", 0)],
    ];
    for (index, attempt) in attempts.iter().enumerate() {
        let rows = attempt
            .iter()
            .map(|(case, status, millis)| {
                let prefix = if part { "rust::" } else { "" };
                let id = format!("{prefix}fork-fixture {case}");
                CaseRow {
                    case_key: keys.for_case(&id),
                    case_id: id,
                    target: target.to_owned(),
                    whole: false,
                    attempt: 1,
                    status: (*status).to_owned(),
                    duration: Some(Duration::from_millis(*millis)),
                    cpu: None,
                    peak_bytes: None,
                }
            })
            .collect::<Vec<_>>();
        seed_run(&mut store, target, now, index, &rows);
    }
}

fn seed_run(store: &mut Store, target: &str, now: Duration, index: usize, rows: &[CaseRow]) {
    let run = RunRow {
        id: format!("seed-{index}"),
        project: "rust-order-fixture".into(),
        started_ms: i64::try_from(now.as_millis()).unwrap() - 100 + index as i64,
        commit: None,
        worktree: "fixture".into(),
        width: 1,
        load_max: None,
        over_full: false,
        fastgate: "fixture".into(),
        filter: None,
    };
    let target = TargetRow {
        target: target.into(),
        status: "passed".into(),
        completion: Completion::Complete,
        wall: Duration::from_secs(1),
        tool: None,
        peak_bytes: None,
        peak_scope: None,
        log: None,
    };
    record(
        store,
        &run,
        &[target],
        rows,
        fastgate_analytics::timings::KEEP_RUNS,
    )
    .unwrap();
}

fn run(sample: &Sample, home: &Home, args: &[&str], planted: bool) -> (Value, String) {
    let mut vars = vec![common::LIGHT_JOBS];
    if planted {
        vars.push(("FIXTURE_RED", "1"));
    }
    let output = fixture::run(sample.dir.path(), home.root(), args, &vars);
    assert_eq!(
        common::code(&output),
        i32::from(planted),
        "{}\n{}",
        common::stdout(&output),
        common::stderr(&output)
    );
    let report = serde_json::from_slice(&output.stdout).expect("JSON receipt");
    let trace = fs::read_to_string(sample.dir.path().join("trace")).unwrap();
    (report, trace)
}

#[test]
fn history_orders_direct_cases_and_cases_inside_parts() {
    for part in [false, true] {
        let (sample, home, target) = sample(part);
        let args = ["run", "--no-fail-fast", target, "--json"];
        let (report, trace) = run(&sample, &home, &args, false);
        assert_eq!(
            trace.lines().collect::<Vec<_>>(),
            [
                "slow",
                "tied-1",
                "tied-2",
                "recovered",
                "failed-first",
                "project",
                "unknown",
                "sibling"
            ]
        );
        assert_eq!(report["targets"][0]["cases"]["passed"], 8);
        assert_eq!(report["targets"][0]["cases"]["skipped"], 1);
    }
}

/// Timing determines the first slots. The failure tie-break still uses this
/// checkout's judgment even when another checkout has a newer result.
#[test]
fn the_failure_tie_break_prefers_this_checkouts_own_outcome() {
    let (sample, home, target) = sample(false);
    let args = ["run", "--no-fail-fast", "--no-cache", target, "--json"];
    let last_failed = || {
        let reader = fastgate_analytics::timings::open_reader(&home)
            .unwrap()
            .unwrap();
        let worktree = sample.dir.path().canonicalize().unwrap();
        fastgate_analytics::timings::case_history(
            &reader,
            "rust-order-fixture",
            target,
            worktree.to_str().unwrap(),
        )
        .unwrap()
        .into_iter()
        .find(|c| c.case_id.ends_with("z_failed_only"))
        .unwrap()
        .last_failed
    };
    assert!(last_failed());
    run(&sample, &home, &args, true);
    newer_outcome(&home, "passed");
    assert!(last_failed());
    run(&sample, &home, &args, false);
    newer_outcome(&home, "failed");
    assert!(!last_failed());
}

/// Another checkout ends the case that fails, later than every run so far.
fn newer_outcome(home: &Home, status: &str) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let id = "fork-fixture seeded::z_failed_only";
    let row = CaseRow {
        case_key: home.case_keys().unwrap().for_case(id),
        case_id: id.into(),
        target: "rust".into(),
        whole: false,
        attempt: 1,
        status: status.into(),
        duration: Some(Duration::from_nanos(1)),
        cpu: None,
        peak_bytes: None,
    };
    let mut store = Store::open(home).unwrap();
    let index = if status == "passed" { 100 } else { 101 };
    seed_run(&mut store, "rust", now, index, &[row]);
}

#[test]
fn the_prior_failure_stops_dispatch_and_keeps_the_neighbourhood() {
    let (sample, home, target) = sample(false);
    // With the cache, the case that fails would run twice, once to see what it opens.
    let args = ["run", "--no-cache", target, "--json"];
    let (report, trace) = run(&sample, &home, &args, true);
    assert_eq!(
        trace.lines().collect::<Vec<_>>(),
        [
            "slow",
            "tied-1",
            "tied-2",
            "recovered",
            "failed-first",
            "sibling"
        ]
    );
    assert_eq!(
        report["stopped"]["first_case"],
        "fork-fixture seeded::z_failed_only"
    );
    assert_eq!(report["stopped"]["neighbourhood"][0]["status"], "passed");
}
