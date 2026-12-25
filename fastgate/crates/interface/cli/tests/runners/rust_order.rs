//! Dispatch from keyed history through the built-in Rust runner's real scheduler.

use super::rust::project;
use super::rust_pool::boundary;
use crate::common::{self, Sample, fixture};
use fastgate_analytics::Store;
use fastgate_analytics::timings::{CaseRow, Completion, RunRow, TargetRow, insights, record};
use fastgate_store::{Home, Located, Source};
use serde_json::Value;
use std::fs;
use std::time::{Duration, Instant};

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

/// The one check of the project. With a second Cargo project beside the first, it runs one part for
/// each of them.
const CHECK: &str = "rust.unit";

fn sample(part: bool) -> (Sample, Home) {
    let sample = project(SOURCE);
    let both = "[src/**, 'Cargo.*', other/**]";
    let rust = boundary("unit: { programs: [lib], parallel: false }").replace("['**']", both);
    sample.config(&[
        ("fastgate.yaml", "id: rust-order-fixture\n"),
        ("boundaries/rust.yaml", &rust),
    ]);
    if part {
        let root = sample.dir.path();
        sample.write(".gitignore", "target\n");
        common::cargo::write_crate(root, "other", "", "#[test] fn beside() {}\n");
        fixture::lock(&root.join("other"), "other");
    }
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    seed(&home, part);
    (sample, home)
}

fn seed(home: &Home, part: bool) {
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
                let prefix = if part { "rust.unit-main::" } else { "" };
                let id = format!("{prefix}fork-fixture {case}");
                CaseRow {
                    case_key: keys.for_case(&id),
                    case_id: id,
                    target: CHECK.to_owned(),
                    whole: false,
                    attempt: 1,
                    status: (*status).to_owned(),
                    duration: Some(Duration::from_millis(*millis)),
                    cpu: None,
                    peak_bytes: None,
                }
            })
            .collect::<Vec<_>>();
        seed_run(&mut store, now, index, &rows);
    }
}

fn seed_run(store: &mut Store, now: Duration, index: usize, rows: &[CaseRow]) {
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
        target: CHECK.into(),
        status: "passed".into(),
        completion: Completion::Complete,
        wall: Duration::from_secs(1),
        waits: Default::default(),
        tests: Default::default(),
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
        let (sample, home) = sample(part);
        let args = ["run", "--no-fail-fast", CHECK, "--json"];
        let (report, trace) = run(&sample, &home, &args, false);
        assert_eq!(
            trace.lines().collect::<Vec<_>>(),
            [
                "failed-first",
                "project",
                "unknown",
                "sibling",
                "slow",
                "tied-1",
                "tied-2",
                "recovered"
            ]
        );
        let passed = 8 + usize::from(part);
        assert_eq!(report["targets"][0]["cases"]["passed"], passed);
        assert_eq!(report["targets"][0]["cases"]["skipped"], 1);
        // One after another, no case is left alone. A check with parts keeps nothing of it.
        let last = Some(("fork-fixture c_recovered".to_owned(), Duration::ZERO));
        assert_eq!(ended_last(&home), last.filter(|_| !part));
    }
}

/// The case that ended last in the newest run, and how long it ran after every other one.
fn ended_last(home: &Home) -> Option<(String, Duration)> {
    let until = Instant::now() + Duration::from_secs(10);
    let kept = insights::read(home.root(), "rust-order-fixture", until, false, &[]);
    let mut targets = kept.expect("history").targets.into_iter();
    let mut found = targets.find(|kept| kept.name == CHECK).expect("the check");
    found.log_runs.swap_remove(0).tests.last
}

/// The whole loop through a run's own records. The case is the shortest one, so its time alone
/// would start it last.
#[test]
fn a_case_that_failed_starts_first_until_it_passes() {
    let (sample, home) = sample(false);
    let args = ["run", "--no-fail-fast", "--no-cache", CHECK, "--json"];
    let first = |planted: bool| {
        let _ = fs::remove_file(sample.dir.path().join("trace"));
        let (_, trace) = run(&sample, &home, &args, planted);
        let place = trace.lines().position(|case| case == "failed-first");
        place.expect("the case ran") == 0
    };
    assert!(
        first(true),
        "it failed in another checkout, and never ran here"
    );
    newer_outcome(&home, "passed");
    assert!(
        first(false),
        "it failed here, whatever another checkout says"
    );
    newer_outcome(&home, "failed");
    assert!(!first(false), "it passed here");
}

/// Another checkout ends the case that fails, later than every run so far.
fn newer_outcome(home: &Home, status: &str) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let id = "fork-fixture seeded::z_failed_only";
    let row = CaseRow {
        case_key: home.case_keys().unwrap().for_case(id),
        case_id: id.into(),
        target: CHECK.into(),
        whole: false,
        attempt: 1,
        status: status.into(),
        duration: Some(Duration::from_nanos(1)),
        cpu: None,
        peak_bytes: None,
    };
    let mut store = Store::open(home).unwrap();
    let index = if status == "passed" { 100 } else { 101 };
    seed_run(&mut store, now, index, &[row]);
}

#[test]
fn the_prior_failure_stops_dispatch_and_keeps_the_neighbourhood() {
    let (sample, home) = sample(false);
    // With the cache, the case that fails would run twice, once to see what it opens.
    let args = ["run", "--no-cache", CHECK, "--json"];
    let (report, trace) = run(&sample, &home, &args, true);
    assert_eq!(
        trace.lines().collect::<Vec<_>>(),
        ["failed-first", "sibling"]
    );
    assert_eq!(
        report["stopped"]["first_case"],
        "fork-fixture seeded::z_failed_only"
    );
    assert_eq!(report["stopped"]["neighbourhood"][0]["status"], "passed");
}
