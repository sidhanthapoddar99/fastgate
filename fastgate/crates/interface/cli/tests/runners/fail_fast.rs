//! Stopping a run, draining work already admitted, and testing the failing module.

use crate::common::{Sample, code, fixture, stdout, write};
use fastgate_analytics::Store;
use fastgate_analytics::timings::{
    KEEP_RUNS, case_stats, open_reader, open_reader_at, recent_runs_known, target_stats,
};
use fastgate_store::{Home, Located, Source};
use serde_json::Value;
use std::fs;
use std::path::Path;

const NATIVE: &str = r#"
[share]
cpu = "2"

[target.rust]
runner = "rust"
manifest = "Cargo.toml"

[target.zz-selected]
runner = "command"
command = ["touch", "later-ran"]
"#;

const CASES: &str = r#"
#[cfg(test)]
mod section {
    #[test]
    fn a_selected_failure() {
        if std::env::var_os("FIXTURE_WAIT_FOR_PEER").is_some() {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !std::path::Path::new("peer-started").exists() {
                assert!(std::time::Instant::now() < until, "peer was never admitted");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        panic!("planted failure");
    }

    #[test]
    fn extra_neighbour() {
        std::fs::write("neighbour-ran", "").unwrap();
    }

    mod nested {
        #[test]
        fn extra_neighbour() {
            std::fs::write("nested-ran", "").unwrap();
        }
    }
}

#[cfg(test)]
mod unrelated {
    #[test]
    fn b_selected_peer() {
        std::fs::write("peer-started", "").unwrap();
        if std::env::var_os("FIXTURE_WAIT_FOR_PEER").is_some() {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        std::fs::write("peer-finished", "").unwrap();
    }

    #[test]
    fn c_selected_omitted() {
        std::fs::write("omitted-ran", "").unwrap();
    }
}
"#;

fn write_fixture(dir: &Path, lanes: u32) {
    write(dir, "src/lib.rs", CASES);
    crate::common::write_project(dir.join("fastgate.toml"), settings(lanes)).expect("targets");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = 'fail-fast-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fixture::lock(dir, "fail-fast-fixture");
}

fn settings(threads: u32) -> String {
    NATIVE
        .replace("cpu = \"2\"", &format!("cpu = \"{threads}\""))
        .replace(
            "manifest = \"Cargo.toml\"",
            &format!("manifest = \"Cargo.toml\"\nthreads = {threads}"),
        )
}

#[test]
fn native_runner_drains_admitted_cases_and_runs_only_the_exact_neighbourhood() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    let parallel = std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2);
    write_fixture(dir, if parallel { 2 } else { 1 });
    let env = [("FIXTURE_WAIT_FOR_PEER", "1")];
    let out = fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &[
            "run",
            "rust",
            "zz-selected",
            "--filter",
            "selected",
            "--filter",
            "a_selected",
            "--json",
        ],
        if parallel { &env } else { &[] },
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON report");
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    assert_stopped_report(&doc, parallel);
    assert_eq!(dir.join("peer-finished").is_file(), parallel);
    assert!(dir.join("neighbour-ran").is_file());
    for marker in ["nested-ran", "omitted-ran"] {
        assert!(!dir.join(marker).exists(), "{marker} unexpectedly exists");
    }
    // On two lanes the command starts beside the Rust target, on its least width, so it is work
    // the run admitted before the failure. On one lane it waits, and the stop keeps it out.
    assert_eq!(dir.join("later-ran").exists(), parallel);
    let (history, _) = sample.json(&["times", "rust", "--slowest", "100"]);
    let rows = history["cases"].as_array().expect("stored case history");
    assert!(rows.iter().all(|row| {
        !row["case_id"]
            .as_str()
            .unwrap()
            .ends_with("c_selected_omitted")
    }));
}
fn assert_stopped_report(doc: &Value, parallel: bool) {
    let stopped = &doc["stopped"];
    assert_eq!(stopped["target"], "rust", "{doc}");
    assert!(
        stopped["first_case"]
            .as_str()
            .unwrap()
            .ends_with(" section::a_selected_failure"),
        "{doc}"
    );
    assert_eq!(doc["failures"][0]["case"], stopped["first_case"], "{doc}");
    assert_eq!(
        stopped["neighbourhood"].as_array().unwrap().len(),
        1,
        "{doc}"
    );
    assert!(
        stopped["neighbourhood"][0]["case"]
            .as_str()
            .unwrap()
            .ends_with(" section::extra_neighbour"),
        "{doc}"
    );
    assert_eq!(stopped["neighbourhood"][0]["status"], "passed");
    let omitted = stopped["not_run"].as_array().expect("known unrun cases");
    assert_eq!(omitted.len(), if parallel { 1 } else { 2 }, "{doc}");
    assert!(
        omitted.iter().any(|id| id
            .as_str()
            .unwrap()
            .ends_with(" unrelated::c_selected_omitted")),
        "{doc}"
    );
    // The other target can acquire its own job. If admitted, its filter miss
    // contributes no case. Otherwise the report must name it as untouched.
    let untouched = stopped["untouched_targets"].as_array().unwrap();
    if untouched.is_empty() {
        assert!(
            doc["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|target| target["name"] == "zz-selected")
                || stopped["stopped_targets"] == serde_json::json!(["zz-selected"]),
            "{doc}"
        );
    } else {
        assert_eq!(untouched, &[serde_json::json!("zz-selected")]);
    }
    assert!(
        stopped["rerun"]
            .as_str()
            .unwrap()
            .starts_with("fastgate run --no-fail-fast --filter selected --filter a_selected rust")
    );
}

#[test]
fn an_unfiltered_stop_keeps_full_target_history_and_verified_case_results() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write_fixture(dir, 1);
    crate::common::write_project(
        dir.join("fastgate.toml"),
        format!("[project]\nid = 'fail-fast-history'\n{}", settings(1)),
    )
    .expect("known project ID");
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .expect("fixture home");
    seed_full_history(&home);

    let out = fixture::run(dir, home.root(), &["run", "rust", "--json"], &[]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("report");
    assert!(
        doc["stopped"]["not_run"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
    );
    assert_full_history(&home);
}

fn seed_full_history(home: &Home) {
    let mut store = Store::open(home).expect("fixture store");
    store
        .batch(|tx| {
            for i in 0..KEEP_RUNS {
                let id = format!("full-{i}");
                let started = i64::try_from(i).expect("small index");
                tx.execute(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
                 VALUES (?1, 'fail-fast-history', ?2, 'w', 1, 0, 'previous')",
                (&id, started),
            )?;
                tx.execute(
                    "INSERT INTO target_run (run_id, target, status, wall_ns)
                 VALUES (?1, 'rust', 'passed', 60000000000)",
                    [&id],
                )?;
            }
            tx.execute(
                "INSERT INTO keyed_case_run
               (run_id, target, whole, case_key, case_id, attempt, status, duration_ns)
             VALUES ('full-0', 'rust', 0, 'oldest', 'oldest', 1, 'passed', 1000000)",
                [],
            )?;
            Ok(())
        })
        .expect("seed full history");
}

fn assert_full_history(home: &Home) {
    let reader = open_reader(home).unwrap().expect("history");
    let stats = target_stats(&reader, "fail-fast-history", "rust")
        .unwrap()
        .unwrap();
    assert_eq!((stats.runs, stats.last_ms), (KEEP_RUNS, 60_000.0));
    let cases = case_stats(&reader, "fail-fast-history", Some("rust")).unwrap();
    assert!(cases.iter().any(|case| case.case_id == "oldest"));
    assert!(cases.iter().any(|case| {
        case.case_id.ends_with(" section::extra_neighbour") && case.last_status == "passed"
    }));
    let runs = recent_runs_known(&reader, 1, &mut Default::default()).expect("the newest run");
    let [target] = runs[0].targets.as_slice() else {
        panic!("one target: {runs:?}");
    };
    assert_eq!((target.target.as_str(), target.complete), ("rust", false));
    let selected = |case: &str| case.ends_with("section::a_selected_failure");
    assert!(runs[0].failures.iter().any(|f| selected(&f.case_id)));
}

#[test]
fn a_complete_failed_command_still_contributes_a_full_timing() {
    let sample = Sample::new();
    crate::common::write_project(
        sample.dir.path().join("fastgate.toml"),
        r#"
[project]
id = "fail-fast-history"

[target.a]
runner = "command"
command = ["false"]
"#,
    )
    .expect("command config");
    let (doc, out) = sample.json(&["run", "a"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["stopped"]["target"], "a");
    let reader = open_reader_at(&sample.home.path().join("fastgate"))
        .unwrap()
        .expect("history");
    let stats = target_stats(&reader, "fail-fast-history", "a")
        .unwrap()
        .expect("the command ran to completion");
    assert_eq!(stats.runs, 1);
}

#[test]
fn a_command_failure_stops_later_targets() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    let targets = r#"
[share]
cpu = "1"

[target.a]
runner = "command"
command = ["false"]

[target.b]
runner = "command"
command = ["touch", "later-ran"]
"#;
    crate::common::write_project(dir.join("fastgate.toml"), targets).expect("default config");
    let (stopped, output) = sample.json(&["run", "a", "b"]);
    assert_eq!(code(&output), 1, "{stopped}");
    assert_eq!(
        stopped["stopped"]["untouched_targets"],
        serde_json::json!(["b"])
    );
    assert!(!dir.join("later-ran").exists());
    assert_eq!(stopped["next"][0], stopped["stopped"]["rerun"]);
    assert_eq!(stopped["stopped"]["rerun"], "fastgate run --no-fail-fast b");
}

#[test]
fn the_opt_out_runs_every_case_and_the_later_target_with_native_rust() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write_fixture(dir, 1);
    let out = fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &["run", "rust", "zz-selected", "--json", "--no-fail-fast"],
        &[],
    );
    let full: Value = serde_json::from_slice(&out.stdout).expect("full Rust run report");
    assert_eq!(code(&out), 1, "{full}");
    assert!(full["stopped"].is_null(), "{full}");
    for marker in [
        "peer-finished",
        "neighbour-ran",
        "nested-ran",
        "omitted-ran",
        "later-ran",
    ] {
        assert!(dir.join(marker).is_file(), "the run omitted {marker}");
    }
}

#[test]
fn an_unrunnable_neighbour_stays_unrun_and_keeps_the_first_failure() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write_fixture(dir, 1);
    let tools = tempfile::tempdir().expect("tool fixture");
    let path = fixture::cargo_shim(
        tools.path(),
        r#"case "$1 $* " in 'test '*' --no-run '*)
    if [ -e fixture-first-build ]; then
        printf '%s\n' '{"reason":"build-finished","success":false}'
        exit 101
    fi
    : > fixture-first-build
esac"#,
    );
    let out = fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &["run", "rust", "zz-selected", "--json"],
        &[("PATH", &path)],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON report");
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(
        doc["failures"][0]["case"], doc["stopped"]["first_case"],
        "{doc}"
    );
    assert_eq!(doc["failures"][0]["status"], "failed", "{doc}");
    let neighbour = &doc["stopped"]["neighbourhood"][0];
    assert_eq!(neighbour["status"], "not_run", "{doc}");
    assert!(
        doc["stopped"]["not_run"]
            .as_array()
            .expect("known unrun cases")
            .contains(&neighbour["case"]),
        "{doc}"
    );
    assert_eq!(
        doc["stopped"]["untouched_targets"],
        serde_json::json!(["zz-selected"])
    );
    assert!(!dir.join("later-ran").exists());
}
